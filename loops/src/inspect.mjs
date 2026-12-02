// Reads Loops and compares it with the manifest. The result is the plan: what apply would change,
// what blocks apply, and which steps stay in the Loops UI. Inspecting never writes to Loops.

import { apiFilter, compareGraphs, desiredGraph, emailMessageIds, hasPendingRef, liveWorkflowHash, loopsRef, normalizeFilter, readLiveGraph } from './graph.mjs';
import { listAll } from './loops-client.mjs';
import { canonicalJson, contentHash, contentMark, readRecord, recordedEmails, revisionMark, workflowRecordFields } from './record.mjs';

/**
 * @param {object} loops Loops client
 * @param {object} desired the validated manifest
 * @param {{mailingListId: string, overwrite?: Set<string>}} options `overwrite` names targets whose
 *   Loops edits were ported into the repo and may now be overwritten
 */
export async function inspect(loops, desired, { mailingListId, overwrite = new Set() }) {
  const plan = { changes: [], blockers: [], notes: [], overwrite };
  const context = { loops, desired, mailingListId, plan };

  await checkMailingList(context);
  const properties = await inspectProperties(context);
  const group = await inspectGroup(context);
  const footers = await inspectFooters(context, group);
  context.footerIds = Object.fromEntries(footers.filter((footer) => footer.live).map((footer) => [footer.language, footer.live.id]));
  const found = await findWorkflows(context, group);
  const liveSegments = new Map((await listAll(loops, '/v1/audience-segments')).map((segment) => [segment.name, segment]));
  context.ref = loopsRef(
    new Map([...found].map(([key, match]) => [key, match.live.id])),
    new Map(desired.segments.filter((segment) => liveSegments.has(segment.name)).map((segment) => [segment.key, liveSegments.get(segment.name).id])),
  );
  const segments = inspectSegments(context, liveSegments);
  const workflows = [];
  for (const spec of desired.workflows) workflows.push(await inspectWorkflow(context, spec, found.get(spec.key)));
  await checkCampaigns(context);
  return { plan, properties, group, footers, segments, workflows };
}

async function checkMailingList({ loops, mailingListId, plan }) {
  const lists = await loops.get('/v1/lists');
  if (!lists.some((list) => list.id === mailingListId)) {
    plan.blockers.push(`the newsletter list ${mailingListId} (LOOPS_NEWSLETTER_LIST_ID) does not exist in Loops`);
  }
}

async function inspectProperties({ loops, desired, plan }) {
  const live = new Map((await loops.get('/v1/contacts/properties', { list: 'custom' })).map((p) => [p.key, p.type]));
  const missing = [];
  for (const property of desired.properties) {
    const type = live.get(property.key);
    if (type === undefined) {
      missing.push(property);
      plan.changes.push(`create contact property ${property.key} (${property.type})`);
    } else if (type !== property.type) {
      plan.blockers.push(
        `contact property ${property.key} is a ${type} in Loops, not a ${property.type}; ` +
          'the API cannot change a property type, so fix it in the Loops UI or in the manifest',
      );
    }
  }
  return { missing };
}

async function inspectGroup({ loops, desired, plan }) {
  const live = (await listAll(loops, '/v1/workflow-groups')).find((group) => group.name === desired.workflowGroup) ?? null;
  if (!live) plan.changes.push(`create workflow group '${desired.workflowGroup}'`);
  return { live, record: live ? readRecord(live.description) : null };
}

async function inspectFooters({ loops, desired, plan }, group) {
  const liveByName = new Map((await listAll(loops, '/v1/footers')).map((footer) => [footer.name, footer]));
  const results = [];
  for (const language of desired.languages) {
    const { name, lmx } = desired.footers.byLanguage[language];
    const target = `footer:${language}`;
    const wanted = { lmx, placement: desired.footers.placement };
    const footer = { language, name, target, wanted, hash: contentHash(wanted), live: null, variant: null };
    const summary = liveByName.get(name);
    if (!summary) {
      footer.status = 'create';
      plan.changes.push(`create and publish footer '${name}'`);
      results.push(footer);
      continue;
    }
    footer.live = await loops.get(`/v1/footers/${summary.id}`);
    footer.variant = footer.live.variants[0] ?? null;
    if (!footer.variant) {
      plan.blockers.push(`footer '${name}' has no content variant; delete it in the Loops UI so apply can recreate it`);
      continue;
    }
    const recorded = group.record?.footers?.[footer.live.id];
    footer.status = classify({
      unchangedSinceApply:
        recorded?.[0] === footer.variant.contentRevisionId && recorded?.[2] === footer.live.placement,
      upToDate: recorded?.[1] === footer.hash,
      equalInLoops:
        footer.variant.draftLmx === lmx && footer.variant.publishedLmx === lmx && footer.live.placement === wanted.placement,
      overwrite: plan.overwrite.has(target),
    });
    reportStatus(plan, footer.status, target, `update and publish footer '${name}'`);
    results.push(footer);
  }
  return results;
}

/** Matches the manifest workflows to the live ones in the group, by recorded key or by name. */
async function findWorkflows(context, group) {
  const { loops, desired, plan } = context;
  const liveByKey = new Map();
  if (group.live) {
    for (const summary of await listAll(loops, '/v1/workflows', { workflowGroupId: group.live.id })) {
      const live = await loops.get(`/v1/workflows/${summary.id}`);
      const record = readRecord(live.description);
      const key = workflowRecordFields(record)?.key ?? `name:${live.name}`;
      if (liveByKey.has(key)) {
        plan.blockers.push(`two workflows in '${desired.workflowGroup}' are '${key}' (${liveByKey.get(key).live.url}, ${live.url}); delete the copy in the Loops UI`);
      }
      liveByKey.set(key, { live, record });
    }
  }
  const found = new Map();
  for (const spec of desired.workflows) {
    const match = liveByKey.get(spec.key) ?? liveByKey.get(`name:${spec.name}`);
    liveByKey.delete(spec.key);
    liveByKey.delete(`name:${spec.name}`);
    if (match) found.set(spec.key, match);
  }
  for (const { live } of liveByKey.values()) {
    plan.notes.push(`workflow '${live.name}' (${live.url}) is not in the manifest; apply leaves it alone, delete it in the Loops UI if it is obsolete`);
  }
  return found;
}

/**
 * Segments are matched by name, which Loops keeps unique. The API can create a segment but not
 * change or delete one, so a segment whose filter differs from the manifest blocks apply.
 */
function inspectSegments({ desired, plan, ref }, liveSegments) {
  return desired.segments.map((spec) => {
    const filter = apiFilter(spec.audience, ref);
    const live = liveSegments.get(spec.name) ?? null;
    const segment = { spec, filter, live };
    if (!live) {
      segment.status = 'create';
      plan.changes.push(`create segment '${spec.name}'`);
    } else if (hasPendingRef(filter)) {
      // A workflow apply creates gets a new ID, which this segment cannot name until it changes.
      segment.status = 'differs';
      plan.blockers.push(
        `segment '${spec.name}' names a workflow that apply has yet to create, and the Loops API cannot change a segment. ` +
          'Delete the segment in the Loops UI so apply recreates it with the new workflow',
      );
    } else if (canonicalJson(normalizeFilter(live.filter)) === canonicalJson(normalizeFilter(filter))) {
      segment.status = 'in-sync';
    } else {
      segment.status = 'differs';
      plan.blockers.push(
        `segment '${spec.name}' differs from the manifest, and the Loops API cannot change a segment. ` +
          `Delete it in the Loops UI so apply recreates it, or set its filter there to ${canonicalJson(filter)}`,
      );
    }
    return segment;
  });
}

/** Campaigns are written in the Loops UI; the plan names the ones that would reach contacts the segment leaves out. */
async function checkCampaigns({ loops, desired, mailingListId, plan, ref }) {
  if (!desired.campaignSegment) return;
  const segment = desired.segments.find((candidate) => candidate.key === desired.campaignSegment);
  const segmentId = ref('segment', segment.key);
  for (const campaign of await listAll(loops, '/v1/campaigns')) {
    const pending = campaign.status === 'Draft' || campaign.status === 'Scheduled';
    if (pending && campaign.mailingListId === null) {
      plan.notes.push(`campaign '${campaign.name}' (${campaign.url}) has no mailing list: choose the newsletter list and the segment '${segment.name}' in the Loops UI`);
    } else if (pending && campaign.mailingListId === mailingListId && campaign.audienceSegmentId !== segmentId) {
      plan.notes.push(
        `campaign '${campaign.name}' (${campaign.url}) sends to the newsletter list without the segment '${segment.name}': ` +
          'choose that segment as its audience in the Loops UI',
      );
    }
  }
}

async function inspectWorkflow(context, spec, found) {
  const { loops, desired, mailingListId, plan, ref } = context;
  const target = `workflow:${spec.key}`;
  const tree = desiredGraph(spec, { languages: desired.languages, defaultLanguage: desired.defaultLanguage, ref });
  const workflow = { spec, target, tree, live: null, record: null, recordedEmails: new Map(), graph: 'create', updates: [], emails: [], rename: false };

  if (!found) {
    plan.changes.push(`create workflow '${spec.name}' with ${spec.emails.length * desired.languages.length} email(s)`);
    plan.notes.push(`start workflow '${spec.name}' in the Loops UI once its previews are reviewed`);
    workflow.emails = desiredEmails(spec, desired).map((email) => ({ ...email, status: 'create' }));
    return workflow;
  }

  workflow.record = workflowRecordFields(found.record);
  const { workflow: live, root } = await readLiveGraph(loops, found.live.id);
  workflow.recordedEmails = recordedEmails(found.record, emailMessageIds(root));
  workflow.live = live;
  workflow.liveHash = liveWorkflowHash(live, root);
  const comparison = compareGraphs(tree, root);
  const listDiffers = live.mailingListId !== mailingListId;
  workflow.rename = live.name !== spec.name;
  workflow.graph = comparison.mismatch ? 'rebuild' : comparison.updates.length > 0 || listDiffers ? 'update' : 'in-sync';
  workflow.updates = comparison.updates;
  workflow.listDiffers = listDiffers;

  if (workflow.graph !== 'in-sync' || workflow.rename) {
    // A record without a graph hash belongs to a workflow apply created but never finished recording.
    const editedInLoops = !workflow.record || (workflow.record.graph !== null && workflow.record.graph !== workflow.liveHash);
    if (editedInLoops && !plan.overwrite.has(target)) {
      plan.blockers.push(
        `${target}: '${live.name}' (${live.url}) differs from the manifest and was changed in Loops since the last apply. ` +
          `Port the change into the repo, then run apply with --overwrite ${target}`,
      );
    }
    plan.changes.push(describeGraphChange(workflow, comparison));
  }

  if (workflow.graph === 'rebuild') {
    await blockOnReplacedEmailEdits(context, workflow, root);
    workflow.emails = desiredEmails(spec, desired).map((email) => ({ ...email, status: 'create' }));
  } else {
    workflow.emails = await inspectEmails(context, workflow, comparison.emails);
  }

  const changesWorkflow =
    workflow.graph !== 'in-sync' || workflow.rename || workflow.emails.some((email) => ['create', 'update'].includes(email.status));
  if (live.status === 'Sending' && changesWorkflow) {
    plan.blockers.push(
      `${target}: '${live.name}' is running. The Loops API cannot change a running workflow: pause it in the Loops UI (${live.url}), ` +
        'then run apply again and resume it there',
    );
  } else if (live.status === 'Draft') {
    plan.notes.push(`workflow '${spec.name}' is a draft: start it in the Loops UI (${live.url}) once its previews are reviewed`);
  } else if (live.status !== 'Sending') {
    plan.notes.push(`workflow '${spec.name}' is paused: resume it in the Loops UI (${live.url}) once its previews are reviewed`);
  }
  return workflow;
}

function describeGraphChange(workflow, comparison) {
  const name = workflow.spec.name;
  if (comparison.mismatch) {
    return `rebuild workflow '${name}' (${comparison.mismatch}); its email nodes and their metrics are replaced`;
  }
  const parts = comparison.updates.map((update) => update.path);
  if (workflow.listDiffers) parts.push('mailing list');
  if (workflow.rename) parts.push(`name '${workflow.live.name}' → '${name}'`);
  return `update workflow '${name}': ${parts.join(', ')}`;
}

/** A rebuild deletes the live emails, so it must not discard content edited in Loops. */
async function blockOnReplacedEmailEdits({ loops, plan }, workflow, root) {
  for (const id of emailMessageIds(root)) {
    const message = await loops.get(`/v1/email-messages/${id}`);
    const recorded = workflow.recordedEmails.get(id);
    const neverWritten = !recorded && message.lmx.trim() === '';
    if (!neverWritten && recorded?.[0] !== revisionMark(id, message.contentRevisionId)) {
      if (plan.overwrite.has(workflow.target)) continue;
      plan.blockers.push(
        `${workflow.target}: the rebuild would delete the email '${message.subject}', which was edited in Loops since the last apply. ` +
          `Port the edit into the repo, then run apply with --overwrite ${workflow.target}`,
      );
    }
  }
}

function desiredEmails(spec, desired) {
  return spec.emails.flatMap((email) =>
    desired.languages.map((language) => {
      const fields = emailFields(desired, email.content[language], language);
      return { emailKey: email.key, language, target: `email:${email.key}/${language}`, fields, hash: contentHash(fields) };
    }),
  );
}

/** The repo's version of one email message, in the shape compared and hashed. */
export function emailFields(desired, content, language) {
  return {
    subject: content.subject,
    previewText: content.previewText,
    fromName: desired.sender.fromName,
    fromEmail: desired.sender.fromEmail,
    replyToEmail: desired.sender.replyToEmail,
    languageCode: language,
    emailFormat: 'styled',
    lmx: content.lmx,
    contactPropertiesFallbacks: content.fallbacks,
    footer: language,
  };
}

async function inspectEmails({ loops, desired, plan, footerIds }, workflow, matched) {
  const byPosition = new Map(desiredEmails(workflow.spec, desired).map((email) => [`${email.emailKey}/${email.language}`, email]));
  const unfinished = isUnfinishedDraft(workflow);
  const results = [];
  let rewritten = 0;
  for (const match of matched) {
    const email = { ...byPosition.get(`${match.emailKey}/${match.language}`), nodeId: match.nodeId, emailMessageId: match.emailMessageId };
    email.live = await loops.get(`/v1/email-messages/${match.emailMessageId}`);
    const recorded = workflow.recordedEmails.get(match.emailMessageId);
    const neverWritten = !recorded && email.live.lmx.trim() === '';
    const writtenUnrecorded = !recorded && !neverWritten && unfinished;
    if (writtenUnrecorded) rewritten += 1;
    email.status =
      neverWritten || writtenUnrecorded
        ? 'update'
        : classify({
            unchangedSinceApply: recorded?.[0] === revisionMark(match.emailMessageId, email.live.contentRevisionId),
            // A footer apply recreated is a repo-side change, so it updates the email.
            upToDate: recorded?.[1] === contentMark(email.hash) && email.live.footerId === footerIds[match.language],
            equalInLoops: liveEmailMatches(email.live, email.fields, footerIds[match.language]),
            overwrite: plan.overwrite.has(email.target),
          });
    reportStatus(plan, email.status, email.target, `update email ${email.target} ('${email.fields.subject}')`);
    results.push(email);
  }
  if (rewritten > 0) {
    plan.notes.push(
      `workflow '${workflow.spec.name}': an earlier apply wrote ${rewritten} email(s) but could not record them, so apply writes ` +
        `them again from the repo. Port any edit made to them in Loops (${workflow.live.url}) into the repo first`,
    );
  }
  return results;
}

/**
 * A draft whose record has no graph hash: apply created it and never finished recording it, as
 * when the record write itself failed. It has never sent, so an email apply wrote without a record
 * is written again rather than reported, and the plan says so.
 */
function isUnfinishedDraft(workflow) {
  return workflow.record !== null && workflow.record.graph === null && workflow.live.status === 'Draft';
}

function liveEmailMatches(live, fields, footerId) {
  const { footer: _footer, contactPropertiesFallbacks, ...comparable } = fields;
  return (
    footerId !== undefined &&
    live.footerId === footerId &&
    Object.entries(comparable).every(([key, value]) => (live[key] ?? '') === value) &&
    canonicalJson(live.contactPropertiesFallbacks ?? {}) === canonicalJson(contactPropertiesFallbacks)
  );
}

/**
 * Decides what apply does with one revisioned object.
 *
 * - Loops still holds what apply recorded (same revision): update when the repo changed since.
 * - Otherwise someone edited it in Loops, unless Loops happens to hold exactly the repo content.
 */
function classify({ unchangedSinceApply, upToDate, equalInLoops, overwrite }) {
  if (unchangedSinceApply) return upToDate ? 'in-sync' : 'update';
  if (equalInLoops) return 'record';
  return overwrite ? 'update' : 'edited-in-loops';
}

function reportStatus(plan, status, target, change) {
  if (status === 'update') plan.changes.push(change);
  if (status === 'edited-in-loops') {
    plan.blockers.push(
      `${target} was edited in Loops since the last apply (or was not created by apply). ` +
        `Port the edit into the repo, then run apply with --overwrite ${target}`,
    );
  }
}

/** Whether apply has anything to write. */
export function hasChanges(state) {
  return state.plan.changes.length > 0 || needsRecordRefresh(state);
}

function needsRecordRefresh(state) {
  return (
    state.footers.some((footer) => footer.status === 'record') ||
    state.workflows.some((workflow) => workflow.emails.some((email) => email.status === 'record'))
  );
}
