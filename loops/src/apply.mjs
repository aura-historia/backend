// Writes the plan to Loops: contact properties, footers, workflow graphs and email drafts, then
// records the revisions it wrote and sends previews. Apply refuses to start while the plan has a
// blocker, so a running workflow or an edit made in the Loops UI is never overwritten.

import { flatten, liveWorkflowHash, loopsRef, readLiveGraph, resolvePending } from './graph.mjs';
import { MANAGED_NOTICE, describeWithRecord } from './record.mjs';

export class ApplyRefused extends Error {
  constructor(blockers) {
    super(`apply refused, nothing was changed:\n${blockers.map((blocker) => `  - ${blocker}`).join('\n')}`);
    this.blockers = blockers;
  }
}

/**
 * @returns {Promise<{written: object[], previews: string}>} the emails it wrote, and what it did about previews
 */
export async function apply(loops, desired, state, { mailingListId, previewRecipients = [], log = () => {} }) {
  if (state.plan.blockers.length > 0) throw new ApplyRefused(state.plan.blockers);

  for (const property of state.properties.missing) {
    log(`creating contact property ${property.key}`);
    await loops.post('/v1/contacts/properties', { name: property.key, type: property.type });
  }
  const group = state.group.live ?? (await createGroup(loops, desired, log));
  const footerIds = await applyFooters(loops, state, group, log);

  const lives = await createMissingWorkflows(loops, state.workflows, { mailingListId, groupId: group.id, log });
  const workflowIds = new Map([...lives].map(([key, live]) => [key, live.id]));
  const segmentIds = await createMissingSegments(loops, state.segments, loopsRef(workflowIds, new Map()), log);
  const ref = loopsRef(workflowIds, segmentIds);
  const written = [];
  for (const workflow of state.workflows) {
    await applyWorkflow({ loops, mailingListId, footerIds, ref, written, log }, workflow, lives.get(workflow.spec.key));
  }

  const previews = await sendPreviews(loops, desired, written, previewRecipients, log);
  return { written, previews };
}

async function createGroup(loops, desired, log) {
  log(`creating workflow group '${desired.workflowGroup}'`);
  return loops.post('/v1/workflow-groups', { name: desired.workflowGroup, description: describeWithRecord({ footers: {} }) });
}

async function applyFooters(loops, state, group, log) {
  const record = { footers: { ...(state.group.record?.footers ?? {}) } };
  const footerIds = {};
  await thenRecord(
    async () => {
      for (const footer of state.footers) footerIds[footer.language] = await applyFooter(loops, footer, record, log);
    },
    async () => {
      const current = new Set([...state.footers.map((footer) => footer.live?.id), ...Object.values(footerIds)]);
      const footers = Object.fromEntries(Object.entries(record.footers).filter(([id]) => current.has(id)));
      const description = describeWithRecord({ footers });
      if (description !== group.description) await loops.post(`/v1/workflow-groups/${group.id}`, { description });
    },
    log,
  );
  return footerIds;
}

async function applyFooter(loops, footer, record, log) {
  if (footer.status === 'in-sync') return footer.live.id;
  if (footer.status === 'record') {
    record.footers[footer.live.id] = [footer.variant.contentRevisionId, footer.hash, footer.live.placement];
    return footer.live.id;
  }
  let { live, variant } = footer;
  if (footer.status === 'create') {
    log(`creating footer '${footer.name}'`);
    live = await loops.post('/v1/footers', { name: footer.name });
    variant = live.variants[0];
  }
  log(`publishing footer '${footer.name}'`);
  const drafted = await loops.post(`/v1/footers/${live.id}/variants/${variant.id}`, {
    expectedRevisionId: variant.contentRevisionId,
    lmx: footer.wanted.lmx,
  });
  const published = await loops.post(`/v1/footers/${live.id}/variants/${variant.id}/publish`, {
    expectedRevisionId: drafted.contentRevisionId,
  });
  if (live.placement !== footer.wanted.placement) {
    await loops.post(`/v1/footers/${live.id}`, { placement: footer.wanted.placement });
  }
  record.footers[live.id] = [published.contentRevisionId, footer.hash, footer.wanted.placement];
  return live.id;
}

/**
 * Creates every workflow the manifest adds, still empty, and returns each workflow's live copy by
 * key. Its record has no graph hash yet, so a plan after a failed build does not see a UI edit.
 */
async function createMissingWorkflows(loops, workflows, { mailingListId, groupId, log }) {
  const lives = new Map();
  for (const workflow of workflows) {
    let live = workflow.live;
    if (!live) {
      log(`creating workflow '${workflow.spec.name}'`);
      live = await loops.post('/v1/workflows', {
        name: workflow.spec.name,
        description: describeWithRecord({ key: workflow.spec.key, graph: null, emails: {} }),
        mailingListId,
        workflowGroupId: groupId,
      });
    }
    lives.set(workflow.spec.key, live);
  }
  return lives;
}

/** Creates the segments Loops lacks, once the workflows their filters name exist; returns every segment ID by key. */
async function createMissingSegments(loops, segments, ref, log) {
  const ids = new Map();
  for (const segment of segments) {
    let live = segment.live;
    if (!live) {
      log(`creating segment '${segment.spec.name}'`);
      const description = [segment.spec.description, MANAGED_NOTICE].filter(Boolean).join('\n\n');
      live = await loops.post('/v1/audience-segments', {
        name: segment.spec.name,
        description,
        filter: resolvePending(segment.filter, ref),
      });
    }
    ids.set(segment.spec.key, live.id);
  }
  return ids;
}

async function applyWorkflow(context, workflow, live) {
  const { loops, log } = context;
  const writesEmails = workflow.emails.some((email) => email.status !== 'in-sync');
  if (workflow.graph === 'in-sync' && !workflow.rename && !writesEmails) return;

  const editor = new WorkflowEditor(loops, live);
  const emailRecords = { ...(workflow.record?.emails ?? {}) };
  // The record holds the workflow as apply left it, so an edit made in Loops meanwhile still shows.
  // Undefined until the graph is written: email writes may move the workflow revision after that.
  let workflowHash = workflow.graph === 'in-sync' && !workflow.rename ? workflow.liveHash : undefined;
  await thenRecord(
    async () => {
      const emailIds = await applyGraph(context, workflow, editor);
      if (workflowHash === undefined) {
        const { workflow: built, root } = await readLiveGraph(loops, editor.id);
        workflowHash = graphLeftByApply(editor, workflow, built, root);
      }
      for (const email of workflow.emails) {
        const emailMessageId = email.emailMessageId ?? emailIds.get(`${email.emailKey}/${email.language}`);
        const record = await applyEmail(context, { ...email, emailMessageId });
        if (record) emailRecords[emailMessageId] = record;
      }
    },
    () => writeWorkflowRecord(loops, editor, workflow, workflowHash, emailRecords),
    log,
  );
}

/**
 * Runs `work`, then `record`, also when `work` failed: the next plan then knows what was written.
 * A failure to record does not hide the failure of the work.
 */
async function thenRecord(work, record, log) {
  let failed = false;
  try {
    await work();
  } catch (error) {
    failed = true;
    throw error;
  } finally {
    try {
      await record();
    } catch (recordError) {
      if (!failed) throw recordError;
      log(`could not record what this apply wrote: ${recordError.message}`);
    }
  }
}

/** Brings the graph in line and returns the email message ID of each new email node. */
async function applyGraph({ mailingListId, ref, log }, workflow, editor) {
  const tree = resolvePending(workflow.tree, ref);
  if (workflow.graph === 'create' || workflow.graph === 'rebuild') {
    log(`building the graph of workflow '${workflow.spec.name}'`);
    const built = await editor.rebuild(tree, mailingListId);
    const pathOf = new Map(
      flatten(tree)
        .filter((node) => node.email)
        .map((node) => [node.path, `${node.email.emailKey}/${node.email.language}`]),
    );
    return new Map([...built].filter(([nodePath]) => pathOf.has(nodePath)).map(([nodePath, node]) => [pathOf.get(nodePath), node.emailMessageId]));
  }
  if (workflow.graph === 'update') {
    log(`updating the graph of workflow '${workflow.spec.name}'`);
    if (workflow.listDiffers) await editor.setMailingList(mailingListId);
    for (const update of workflow.updates) await editor.configure(update.nodeId, update.type, resolvePending(update.config, ref));
  }
  if (workflow.rename) await editor.updateProperties({ name: workflow.spec.name });
  return new Map();
}

/** Writes one email when it changed; returns its new record entry, or null when it kept its record. */
async function applyEmail({ loops, footerIds, written, log }, email) {
  if (email.status === 'in-sync') return null;
  const live = email.live ?? (await loops.get(`/v1/email-messages/${email.emailMessageId}`));
  if (email.status === 'record') return [live.contentRevisionId, email.hash];

  log(`writing email ${email.target}`);
  const { footer, contactPropertiesFallbacks, ...fields } = email.fields;
  const staleFallbacks = Object.keys(live.contactPropertiesFallbacks ?? {}).filter((key) => !(key in contactPropertiesFallbacks));
  const updated = await loops.post(`/v1/email-messages/${email.emailMessageId}`, {
    expectedRevisionId: live.contentRevisionId,
    ...fields,
    footerId: footerIds[footer],
    contactPropertiesFallbacks: {
      ...Object.fromEntries(staleFallbacks.map((key) => [key, null])),
      ...contactPropertiesFallbacks,
    },
  });
  written.push({ emailMessageId: email.emailMessageId, emailKey: email.emailKey, target: email.target, language: email.language });
  for (const warning of updated.warnings ?? []) log(`  ${email.target}: ${warning.message}`);
  return [updated.contentRevisionId, email.hash];
}

/**
 * Records the workflow this apply left behind and the revisions of the emails still in it. Email
 * writes may move the workflow revision, so the record is written against the current one.
 */
async function writeWorkflowRecord(loops, editor, workflow, workflowHash, emailRecords) {
  const { workflow: live, root } = await readLiveGraph(loops, editor.id);
  // A graph write that failed leaves the hash unknown; no email of this workflow was written then.
  const graph = workflowHash === undefined ? graphLeftByApply(editor, workflow, live, root) : workflowHash;
  editor.track({ workflow: live });
  const emailIds = new Set(flatten(root).map((node) => node.config.emailMessageId).filter(Boolean));
  const description = describeWithRecord({
    key: workflow.spec.key,
    graph,
    emails: Object.fromEntries(Object.entries(emailRecords).filter(([id]) => emailIds.has(id))),
  });
  await editor.updateProperties({ description });
}

/**
 * The graph hash to record for a workflow read right after apply's graph writes. Only the revision
 * apply's last write returned shows the graph as apply left it. Another one means the workflow
 * also changed elsewhere, in the Loops UI or through a write whose answer was lost, and its hash
 * would pass that change off as apply's own. The previous record then stays, so the next plan
 * reports the difference instead of overwriting it.
 */
function graphLeftByApply(editor, workflow, live, root) {
  return live.workflowRevisionId === editor.revision ? liveWorkflowHash(live, root) : (workflow.record?.graph ?? null);
}

async function sendPreviews(loops, desired, written, recipients, log) {
  if (written.length === 0) return 'no email changed, so no previews were sent';
  if (recipients.length === 0) return 'LOOPS_PREVIEW_RECIPIENTS is not set, so no previews were sent';
  for (const email of written) {
    log(`sending a preview of ${email.target}`);
    await loops.post(`/v1/email-messages/${email.emailMessageId}/preview`, {
      emails: recipients,
      contactProperties: { ...desired.previewContact, language: email.language },
    });
  }
  return `sent previews of ${written.length} email(s) to ${recipients.length} recipient(s)`;
}

/** Edits one workflow graph, carrying the workflow revision from each response to the next request. */
export class WorkflowEditor {
  constructor(loops, workflow) {
    this.loops = loops;
    this.id = workflow.id;
    this.track({ workflow });
  }

  track(response) {
    if (response.workflow) {
      this.workflow = response.workflow;
      this.revision = response.workflow.workflowRevisionId;
    } else if (response.workflowRevisionId !== undefined) {
      this.revision = response.workflowRevisionId;
    }
    return response;
  }

  async mutate(method, suffix, body) {
    const response = await this.loops.request(method, `/v1/workflows/${this.id}${suffix}`, {
      body: { expectedRevisionId: this.revision, ...body },
    });
    if (response?.status === 'queuedContactsFound') {
      throw new Error(
        `workflow ${this.id}: ${response.queuedContactCount} queued contact(s) would be discarded; ` +
          'apply never discards contacts, so let them pass or change the workflow in the Loops UI',
      );
    }
    return this.track(response ?? {});
  }

  updateProperties(fields) {
    return this.mutate('POST', '', fields);
  }

  setMailingList(mailingListId) {
    return this.mutate('POST', '/mailing-list', { mailingListId, queuedContactPolicy: 'fail' });
  }

  configure(nodeId, type, config) {
    const payload = nodePayload(type, config);
    return payload ? this.mutate('POST', `/nodes/${nodeId}`, { payload }) : null;
  }

  async deleteSubtree(nodeId) {
    return this.mutate('DELETE', `/nodes/${nodeId}/recursive`, { queuedContactPolicy: 'fail' });
  }

  /**
   * Replaces everything after the trigger with the desired tree. Returns path → built node. It
   * starts from the revision inspect read, so a change made in Loops since then fails with 409.
   */
  async rebuild(tree, mailingListId) {
    if (this.workflow.mailingListId !== mailingListId) await this.setMailingList(mailingListId);
    const rootId = this.workflow.rootNodeId;
    await this.configure(rootId, tree.type, tree.config);
    for (const childId of [...this.workflow.nodes[rootId].nextNodeIds]) {
      if (this.workflow.nodes[childId]?.typeName !== 'ExitAction') await this.deleteSubtree(childId);
    }
    const next = this.workflow.nodes[rootId].nextNodeIds.length;
    if (next !== 1) {
      throw new Error(
        `workflow ${this.id}: after removing the old nodes the trigger has ${next} next node(s), not one exit; ` +
          'apply cannot build on it, so delete the workflow in the Loops UI and apply again',
      );
    }
    const built = new Map([[tree.path, { nodeId: rootId }]]);
    for (const child of tree.children) await this.build(child, rootId, built);
    return built;
  }

  async build(desired, fromNodeId, built) {
    const created = await this.mutate('POST', '/nodes', { insertMode: 'after', nodeTypeName: desired.type, fromNodeId });
    const nodeId = created.node.id;
    built.set(desired.path, { nodeId, emailMessageId: created.node.emailMessageId });
    if (desired.type === 'BranchNode') {
      const branches = await this.shapeBranches(nodeId, desired.children.length);
      for (const [index, child] of desired.children.entries()) {
        await this.configure(branches[index], child.type, child.config);
        built.set(child.path, { nodeId: branches[index] });
        for (const grandchild of child.children) await this.build(grandchild, branches[index], built);
      }
      return;
    }
    await this.configure(nodeId, desired.type, desired.config);
    for (const child of desired.children) await this.build(child, nodeId, built);
  }

  /** Gives a new branch node exactly `count` audience-filter paths, in left-to-right order. */
  async shapeBranches(branchId, count) {
    while (this.workflow.nodes[branchId].nextNodeIds.length < count) {
      await this.mutate('POST', `/nodes/${branchId}/add-branch`, {});
    }
    while (this.workflow.nodes[branchId].nextNodeIds.length > count) {
      await this.deleteSubtree(this.workflow.nodes[branchId].nextNodeIds.at(-1));
    }
    return [...this.workflow.nodes[branchId].nextNodeIds];
  }
}

function nodePayload(type, config) {
  switch (type) {
    case 'AddToListTrigger':
      return { typeName: 'AddToListTrigger', reEligible: config.reEligible };
    case 'ContactPropertyTrigger':
      return { typeName: 'ContactPropertyTrigger', contactPropertyQuery: config.contactPropertyQuery, reEligible: config.reEligible };
    case 'TimerAction':
      return { amount: config.amount, unit: config.unit };
    case 'AudienceFilter':
      return { audienceSegmentId: config.audienceSegmentId, audienceFilter: config.audienceFilter, appliesDownstream: config.appliesDownstream };
    default:
      return null;
  }
}
