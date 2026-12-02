import assert from 'node:assert/strict';
import { describe, test } from 'node:test';

import { ApplyRefused, apply } from '../src/apply.mjs';
import { hasChanges, inspect } from '../src/inspect.mjs';
import { loadManifest } from '../src/manifest.mjs';
import { FakeLoops, NEWSLETTER_LIST_ID } from './fake-loops.mjs';
import { LANGUAGES, REENGAGEMENT, REPO_LOOPS, SEARCH_ALERTS, WELCOME, writeFixture } from './fixture.mjs';

const OPTIONS = { mailingListId: NEWSLETTER_LIST_ID };
const PREVIEWS = ['team@example.com'];

async function plan(loops, desired, overwrite = []) {
  return inspect(loops, desired, { ...OPTIONS, overwrite: new Set(overwrite) });
}

async function applyAll(loops, desired, overwrite = []) {
  return apply(loops, desired, await plan(loops, desired, overwrite), { ...OPTIONS, previewRecipients: PREVIEWS });
}

async function appliedLoops(workflows = [WELCOME, SEARCH_ALERTS]) {
  const loops = new FakeLoops();
  const desired = loadManifest(writeFixture({ workflows }));
  await applyAll(loops, desired);
  return { loops, desired };
}

function withSubject(desired, emailKey, language, subject) {
  const copy = structuredClone(desired);
  const email = copy.workflows.flatMap((workflow) => workflow.emails).find((candidate) => candidate.key === emailKey);
  email.content[language].subject = subject;
  return copy;
}

function germanLane(workflow) {
  return [...workflow.nodes.values()].find(
    (node) => node.typeName === 'AudienceFilter' && node.audienceFilter?.conditions?.some((condition) => condition.key === 'language' && condition.value === 'de'),
  );
}

function messageOf(loops, workflowName, subject) {
  const workflow = loops.workflowByName(workflowName);
  const node = [...workflow.nodes.values()].find(
    (candidate) => candidate.typeName === 'SendEmailAction' && loops.messages.get(candidate.emailMessageId).subject === subject,
  );
  return loops.messages.get(node.emailMessageId);
}

describe('the repository content', () => {
  test('should apply to an empty Loops team and leave a plan without differences', async () => {
    const loops = new FakeLoops();
    const desired = loadManifest(REPO_LOOPS);
    await applyAll(loops, desired);
    const after = await plan(loops, desired);
    assert.deepEqual(after.plan.changes, []);
    assert.deepEqual(after.plan.blockers, []);
    assert.deepEqual(
      [...loops.workflows.values()].map((workflow) => workflow.name),
      desired.workflows.map((workflow) => workflow.name),
    );
  });
});

describe('apply on an empty Loops team', () => {
  test('should leave a plan without differences', async () => {
    const { loops, desired } = await appliedLoops();
    const after = await plan(loops, desired);
    assert.deepEqual(after.plan.changes, []);
    assert.deepEqual(after.plan.blockers, []);
    assert.equal(hasChanges(after), false);
  });

  test('should create the properties, one published footer per language and the workflows as drafts', async () => {
    const { loops } = await appliedLoops();
    assert.ok(loops.properties.some((property) => property.key === 'searchAlertCount' && property.type === 'number'));
    assert.deepEqual(
      [...loops.footers.values()].map((footer) => [footer.name, footer.placement, footer.variants[0].publishedLmx !== null]),
      LANGUAGES.map((language) => [`Aura Historia (${language})`, 'inside', true]),
    );
    assert.deepEqual(
      [...loops.workflows.values()].map((workflow) => [workflow.name, workflow.status, workflow.mailingListId]),
      [
        ['Welcome', 'Draft', NEWSLETTER_LIST_ID],
        ['Feature: search alerts', 'Draft', NEWSLETTER_LIST_ID],
      ],
    );
  });

  test('should write every email in its language with that language footer', async () => {
    const { loops } = await appliedLoops();
    const footerByName = new Map([...loops.footers.values()].map((footer) => [footer.name, footer.id]));
    for (const language of LANGUAGES) {
      const message = messageOf(loops, 'Feature: search alerts', `feature-search-alerts (${language})`);
      assert.equal(message.languageCode, language);
      assert.equal(message.footerId, footerByName.get(`Aura Historia (${language})`));
      assert.equal(message.fromName, 'Aura Historia');
      assert.deepEqual(message.contactPropertiesFallbacks, { firstName: 'there' });
    }
  });

  test('should branch each workflow into one lane per language, English last as the catch-all', async () => {
    const { loops } = await appliedLoops([SEARCH_ALERTS]);
    const workflow = loops.workflowByName('Feature: search alerts');
    const trigger = workflow.nodes.get(workflow.rootNodeId);
    assert.equal(trigger.typeName, 'AddToListTrigger');
    assert.equal(trigger.reEligible, false);
    const day = workflow.nodes.get(trigger.nextNodeIds[0]);
    assert.deepEqual([day.typeName, day.amount, day.unit], ['TimerAction', 2, 'd']);
    const lanes = workflow.nodes.get(day.nextNodeIds[0]).nextNodeIds.map((id) => workflow.nodes.get(id));
    assert.deepEqual(
      lanes.map((lane) => lane.audienceFilter?.conditions[0].value ?? 'everyone else'),
      ['de', 'es', 'fr', 'it', 'everyone else'],
    );
    const audience = workflow.nodes.get(lanes[0].nextNodeIds[0]);
    assert.equal(audience.appliesDownstream, false);
    assert.deepEqual(audience.audienceFilter.conditions, [{ type: 'property', key: 'searchAlertCount', operator: 'equals', value: 0 }]);
  });

  test('should send a preview of every written email to the team', async () => {
    const { loops } = await appliedLoops();
    assert.equal(loops.previews.length, (WELCOME.emails.length + SEARCH_ALERTS.emails.length) * LANGUAGES.length);
    assert.ok(loops.previews.every((preview) => preview.emails[0] === PREVIEWS[0] && LANGUAGES.includes(preview.contactProperties.language)));
  });
});

describe('a repo change', () => {
  test('should update only the changed email, keeping its email node', async () => {
    const { loops, desired } = await appliedLoops();
    const before = messageOf(loops, 'Welcome', 'welcome-newsletter (fr)');
    const changed = withSubject(desired, 'welcome-newsletter', 'fr', 'Bienvenue chez Aura Historia');
    const state = await plan(loops, changed);
    assert.deepEqual(state.plan.changes, ["update email email:welcome-newsletter/fr ('Bienvenue chez Aura Historia')"]);
    await apply(loops, changed, state, OPTIONS);
    assert.equal(loops.messages.get(before.id).subject, 'Bienvenue chez Aura Historia');
    assert.deepEqual((await plan(loops, changed)).plan.changes, []);
  });

  test('should update a timer in place when the day changes', async () => {
    const { loops, desired } = await appliedLoops();
    const changed = structuredClone(desired);
    changed.workflows[1].day = 3;
    const messages = [...loops.messages.keys()];
    const state = await plan(loops, changed);
    assert.deepEqual(state.plan.changes, ["update workflow 'Feature: search alerts': trigger/day"]);
    await apply(loops, changed, state, OPTIONS);
    assert.deepEqual([...loops.messages.keys()], messages);
    assert.deepEqual((await plan(loops, changed)).plan.changes, []);
  });

  test('should rebuild a workflow whose shape changed', async () => {
    const { loops, desired } = await appliedLoops();
    const changed = structuredClone(desired);
    changed.workflows[1].initialWait = { amount: 2, unit: 'h' };
    const state = await plan(loops, changed);
    assert.match(state.plan.changes[0], /^rebuild workflow 'Feature: search alerts' \(trigger\/wait\/day: expected TimerAction/);
    await apply(loops, changed, state, OPTIONS);
    assert.deepEqual((await plan(loops, changed)).plan.changes, []);
  });
});

describe('a running workflow', () => {
  test('should refuse to change it and name what to pause in the Loops UI', async () => {
    const { loops, desired } = await appliedLoops();
    const workflow = loops.workflowByName('Welcome');
    loops.startWorkflow(workflow.id);
    const changed = withSubject(desired, 'welcome-newsletter', 'de', 'Willkommen');
    const state = await plan(loops, changed);
    assert.deepEqual(state.plan.blockers, [
      `workflow:welcome: 'Welcome' is running. The Loops API cannot change a running workflow: pause it in the Loops UI (${workflow.url}), then run apply again and resume it there`,
    ]);
    const writes = loops.writes.length;
    await assert.rejects(apply(loops, changed, state, OPTIONS), ApplyRefused);
    assert.equal(loops.writes.length, writes);
  });

  test('should not block when the running workflow is unchanged', async () => {
    const { loops, desired } = await appliedLoops();
    loops.startWorkflow(loops.workflowByName('Welcome').id);
    const state = await plan(loops, desired);
    assert.deepEqual(state.plan.blockers, []);
    assert.equal(hasChanges(state), false);
  });

  test('should name the start of a new workflow as a step in the Loops UI', async () => {
    const { loops, desired } = await appliedLoops();
    const state = await plan(loops, desired);
    assert.ok(state.plan.notes.some((note) => note.startsWith("workflow 'Welcome' is a draft: start it in the Loops UI")));
  });
});

describe('an edit made in the Loops UI', () => {
  test('should be reported for an email, not overwritten', async () => {
    const { loops, desired } = await appliedLoops();
    const message = messageOf(loops, 'Welcome', 'welcome-newsletter (it)');
    loops.editEmailInUi(message.id, '<Paragraph>Edited in Loops</Paragraph>');
    const state = await plan(loops, desired);
    assert.deepEqual(state.plan.blockers, [
      'email:welcome-newsletter/it was edited in Loops since the last apply (or was not created by apply). ' +
        'Port the edit into the repo, then run apply with --overwrite email:welcome-newsletter/it',
    ]);
    await assert.rejects(apply(loops, desired, state, OPTIONS), ApplyRefused);
    assert.equal(loops.messages.get(message.id).lmx, '<Paragraph>Edited in Loops</Paragraph>');
  });

  test('should be overwritten once the target is named with --overwrite', async () => {
    const { loops, desired } = await appliedLoops();
    const message = messageOf(loops, 'Welcome', 'welcome-newsletter (it)');
    loops.editEmailInUi(message.id, '<Paragraph>Edited in Loops</Paragraph>');
    await applyAll(loops, desired, ['email:welcome-newsletter/it']);
    assert.notEqual(loops.messages.get(message.id).lmx, '<Paragraph>Edited in Loops</Paragraph>');
    assert.deepEqual((await plan(loops, desired)).plan.blockers, []);
  });

  test('should be reported for a footer', async () => {
    const { loops, desired } = await appliedLoops([]);
    const footer = [...loops.footers.values()].find((candidate) => candidate.name === 'Aura Historia (de)');
    loops.editFooterInUi(footer.id, '<Paragraph>{system.company_name} {system.company_address} <Link href="{system.unsubscribe_link}">Weg</Link></Paragraph>');
    assert.deepEqual((await plan(loops, desired)).plan.blockers, [
      'footer:de was edited in Loops since the last apply (or was not created by apply). Port the edit into the repo, then run apply with --overwrite footer:de',
    ]);
  });

  test('should be reported for a workflow graph', async () => {
    const { loops, desired } = await appliedLoops([SEARCH_ALERTS]);
    const workflow = loops.workflowByName('Feature: search alerts');
    const day = workflow.nodes.get(workflow.nodes.get(workflow.rootNodeId).nextNodeIds[0]);
    loops.editNodeInUi(workflow.id, day.id, { amount: 5 });
    const [blocker] = (await plan(loops, desired)).plan.blockers;
    assert.match(blocker, /^workflow:feature-search-alerts: 'Feature: search alerts' \(.+\) differs from the manifest and was changed in Loops since the last apply/);
  });
});

describe('an apply that fails part-way', () => {
  test('should record what it wrote, so the next plan resumes without reporting UI edits', async () => {
    const loops = new FakeLoops();
    const desired = loadManifest(writeFixture({ workflows: [SEARCH_ALERTS] }));
    const request = loops.request.bind(loops);
    let emailWrites = 0;
    loops.request = async (method, path, options) => {
      if (method === 'POST' && /^\/v1\/email-messages\/[^/]+$/.test(path) && ++emailWrites === 3) {
        throw new Error('connection reset');
      }
      return request(method, path, options);
    };
    await assert.rejects(applyAll(loops, desired), /connection reset/);
    loops.request = request;

    const state = await plan(loops, desired);
    assert.deepEqual(state.plan.blockers, []);
    assert.equal(state.plan.changes.length, 3);
    await apply(loops, desired, state, OPTIONS);
    assert.deepEqual((await plan(loops, desired)).plan.changes, []);
  });
});

describe('an apply whose first workflow record write failed', () => {
  // The state the first production apply left: every workflow created with a version 1 record and
  // no graph hash, the first one's graph built and emails written, then its record refused.
  async function firstApplyState() {
    const loops = new FakeLoops();
    const desired = loadManifest(writeFixture({ workflows: [WELCOME, SEARCH_ALERTS] }));
    const request = loops.request.bind(loops);
    loops.request = async (method, path, options) => {
      if (method === 'POST' && /^\/v1\/workflows\/[^/]+$/.test(path) && options.body.description !== undefined) {
        throw new Error('fake Loops 400: String must contain at most 255 character(s)');
      }
      return request(method, path, options);
    };
    await assert.rejects(applyAll(loops, desired), /at most 255/);
    loops.request = request;
    for (const [key, name] of [['welcome', 'Welcome'], ['feature-search-alerts', 'Feature: search alerts']]) {
      loops.workflowByName(name).description =
        `Managed from the aura-historia/backend repository (loops/). Change it there: edits made in Loops are reported, not overwritten.\n\n` +
        `aura-loops-record:{"v":1,"key":"${key}","graph":null,"emails":{}}`;
    }
    return { loops, desired };
  }

  test('should write the unrecorded emails again and build the other workflows, without blockers', async () => {
    const { loops, desired } = await firstApplyState();
    const state = await plan(loops, desired);
    assert.deepEqual(state.plan.blockers, []);
    const welcomeEmails = WELCOME.emails.length * LANGUAGES.length;
    assert.equal(state.plan.changes.filter((change) => change.startsWith('update email email:welcome-')).length, welcomeEmails);
    assert.ok(state.plan.changes.some((change) => change.startsWith("rebuild workflow 'Feature: search alerts'")));
    assert.ok(state.plan.notes.some((note) => note.startsWith(`workflow 'Welcome': an earlier apply wrote ${welcomeEmails} email(s) but could not record them`)));

    const { written } = await apply(loops, desired, state, { ...OPTIONS, previewRecipients: PREVIEWS });
    assert.equal(written.length, welcomeEmails + SEARCH_ALERTS.emails.length * LANGUAGES.length);
    const after = await plan(loops, desired);
    assert.deepEqual([after.plan.changes, after.plan.blockers], [[], []]);
    for (const workflow of loops.workflows.values()) assert.ok(workflow.description.length <= 255, workflow.name);
  });

  test('should report the unrecorded emails instead once the workflow has been started', async () => {
    const { loops, desired } = await firstApplyState();
    loops.workflowByName('Welcome').status = 'Paused';
    const { blockers } = (await plan(loops, desired)).plan;
    assert.equal(blockers.filter((blocker) => /^email:welcome-.* was edited in Loops/.test(blocker)).length, WELCOME.emails.length * LANGUAGES.length);
  });

  test('should still report an edit made in Loops once the workflow is recorded', async () => {
    const { loops, desired } = await firstApplyState();
    await applyAll(loops, desired);
    const message = messageOf(loops, 'Welcome', 'welcome-newsletter (de)');
    loops.editEmailInUi(message.id, '<Paragraph>Edited in Loops</Paragraph>');
    assert.deepEqual((await plan(loops, desired)).plan.blockers, [
      'email:welcome-newsletter/de was edited in Loops since the last apply (or was not created by apply). ' +
        'Port the edit into the repo, then run apply with --overwrite email:welcome-newsletter/de',
    ]);
  });
});

describe('an apply that fails before reaching unchanged emails', () => {
  test('should keep the records of the emails it did not touch', async () => {
    const { loops, desired } = await appliedLoops([SEARCH_ALERTS]);
    const changed = withSubject(withSubject(desired, 'feature-search-alerts', 'de', 'Neu'), 'feature-search-alerts', 'it', 'Nuovo');
    const request = loops.request.bind(loops);
    loops.request = async (method, path, options) => {
      if (method === 'POST' && /^\/v1\/email-messages\/[^/]+$/.test(path)) throw new Error('connection reset');
      return request(method, path, options);
    };
    await assert.rejects(applyAll(loops, changed), /connection reset/);
    loops.request = request;

    const state = await plan(loops, changed);
    assert.deepEqual(state.plan.blockers, []);
    assert.deepEqual(state.plan.changes, [
      "update email email:feature-search-alerts/de ('Neu')",
      "update email email:feature-search-alerts/it ('Nuovo')",
    ]);
  });
});

describe('more edits made in the Loops UI', () => {
  test('should report a changed mailing list or name instead of reverting it', async () => {
    for (const fields of [{ mailingListId: 'list-other' }, { name: 'Renamed in Loops' }]) {
      const { loops, desired } = await appliedLoops([SEARCH_ALERTS]);
      loops.editWorkflowInUi(loops.workflowByName('Feature: search alerts').id, fields);
      const [blocker] = (await plan(loops, desired)).plan.blockers;
      assert.match(blocker, /^workflow:feature-search-alerts: .* was changed in Loops since the last apply/);
    }
  });

  test('should report a footer placement changed in Loops', async () => {
    const { loops, desired } = await appliedLoops([]);
    const footer = [...loops.footers.values()].find((candidate) => candidate.name === 'Aura Historia (fr)');
    loops.editFooterPlacementInUi(footer.id, 'below');
    assert.match((await plan(loops, desired)).plan.blockers[0], /^footer:fr was edited in Loops/);
  });

  test('should move the emails to a footer apply recreated after a rename in Loops', async () => {
    const { loops, desired } = await appliedLoops([SEARCH_ALERTS]);
    const footer = [...loops.footers.values()].find((candidate) => candidate.name === 'Aura Historia (de)');
    footer.name = 'Renamed in Loops';
    await applyAll(loops, desired);
    const recreated = [...loops.footers.values()].find((candidate) => candidate.name === 'Aura Historia (de)');
    assert.notEqual(recreated.id, footer.id);
    assert.equal(messageOf(loops, 'Feature: search alerts', 'feature-search-alerts (de)').footerId, recreated.id);
    assert.deepEqual((await plan(loops, desired)).plan.changes, []);
  });

  test('should fail a rebuild when the workflow changed in Loops after the plan', async () => {
    const { loops, desired } = await appliedLoops([SEARCH_ALERTS]);
    const changed = structuredClone(desired);
    changed.workflows[0].initialWait = { amount: 2, unit: 'h' };
    const state = await plan(loops, changed);
    const workflow = loops.workflowByName('Feature: search alerts');
    loops.editNodeInUi(workflow.id, workflow.rootNodeId, {});
    await assert.rejects(apply(loops, changed, state, OPTIONS), /stale expectedRevisionId/);
    assert.equal(workflow.nodes.get(workflow.rootNodeId).nextNodeIds.length, 1);
    assert.equal([...workflow.nodes.values()].filter((node) => node.typeName === 'SendEmailAction').length, LANGUAGES.length);
  });

  test('should keep reporting an edit made in Loops while an apply changed the graph', async () => {
    const changes = [
      ['update', (workflow) => (workflow.day = 3)],
      ['rebuild', (workflow) => (workflow.initialWait = { amount: 2, unit: 'h' })],
    ];
    for (const [kind, change] of changes) {
      const { loops, desired } = await appliedLoops([SEARCH_ALERTS]);
      const changed = structuredClone(desired);
      change(changed.workflows[0]);
      const state = await plan(loops, changed);
      const workflow = loops.workflowByName('Feature: search alerts');
      const lane = germanLane(workflow);
      const edited = { match: 'all', conditions: [{ type: 'property', key: 'language', operator: 'equals', value: 'de-AT' }] };
      loops.editNodeInUi(workflow.id, lane.id, { audienceFilter: edited });
      await assert.rejects(apply(loops, changed, state, OPTIONS), /stale expectedRevisionId/, kind);

      const [blocker] = (await plan(loops, changed)).plan.blockers;
      assert.match(blocker, /^workflow:feature-search-alerts: .* was changed in Loops since the last apply/, kind);
      assert.deepEqual(lane.audienceFilter, edited, kind);
    }
  });

  test('should report an edit made in Loops between the last graph write and the record', async () => {
    const { loops, desired } = await appliedLoops([SEARCH_ALERTS]);
    const changed = structuredClone(desired);
    changed.workflows[0].day = 3;
    const state = await plan(loops, changed);
    const workflow = loops.workflowByName('Feature: search alerts');
    const request = loops.request.bind(loops);
    let edited = false;
    loops.request = async (method, path, options) => {
      if (!edited && method === 'GET' && path === `/v1/workflows/${workflow.id}`) {
        edited = true;
        loops.editNodeInUi(workflow.id, germanLane(workflow).id, { audienceFilter: { match: 'all', conditions: [] } });
      }
      return request(method, path, options);
    };
    await apply(loops, changed, state, OPTIONS);
    loops.request = request;

    assert.ok(edited);
    const [blocker] = (await plan(loops, changed)).plan.blockers;
    assert.match(blocker, /^workflow:feature-search-alerts: .* was changed in Loops since the last apply/);
  });

  test('should not report never-written emails of a graph build that failed', async () => {
    const loops = new FakeLoops();
    const desired = loadManifest(writeFixture({ workflows: [SEARCH_ALERTS] }));
    const request = loops.request.bind(loops);
    let emailNodes = 0;
    loops.request = async (method, path, options) => {
      if (method === 'POST' && path.endsWith('/nodes') && options.body.nodeTypeName === 'SendEmailAction' && ++emailNodes === 3) {
        throw new Error('connection reset');
      }
      return request(method, path, options);
    };
    await assert.rejects(applyAll(loops, desired), /connection reset/);
    loops.request = request;

    const state = await plan(loops, desired);
    assert.deepEqual(state.plan.blockers, []);
    await apply(loops, desired, state, OPTIONS);
    assert.deepEqual((await plan(loops, desired)).plan.changes, []);
  });
});

describe('re-engagement workflows and segments', () => {
  async function appliedReengagement() {
    const loops = new FakeLoops();
    const desired = loadManifest(writeFixture(REENGAGEMENT));
    await applyAll(loops, desired);
    return { loops, desired, workflow: loops.workflowByName('Re-engagement: dormant') };
  }

  test('should create the segments with the Loops ID of the workflow they name, and filter every lane by the campaign segment', async () => {
    const { loops, desired, workflow } = await appliedReengagement();
    const sunset = loops.segmentByName('Sunset');
    const campaignAudience = loops.segmentByName('Campaign audience');
    assert.deepEqual(sunset.filter.conditions[1], { type: 'activity', action: 'opened', negate: true, target: 'workflow', id: workflow.id });
    assert.deepEqual(
      campaignAudience.filter.conditions.map((condition) => condition.operator ?? `${condition.action} ${condition.negate}`),
      ['notEquals', 'empty', 'opened false'],
    );
    const trigger = workflow.nodes.get(workflow.rootNodeId);
    assert.deepEqual([trigger.typeName, trigger.reEligible], ['ContactPropertyTrigger', true]);
    const audiences = [...workflow.nodes.values()].filter((node) => node.typeName === 'AudienceFilter' && node.audienceSegmentId);
    assert.equal(audiences.length, LANGUAGES.length);
    assert.ok(audiences.every((node) => node.audienceSegmentId === campaignAudience.id));
    assert.deepEqual((await plan(loops, desired)).plan.changes, []);
  });

  test('should block on a segment changed in Loops, which the API cannot change back', async () => {
    const { loops, desired } = await appliedReengagement();
    loops.segmentByName('Sunset').filter.conditions.pop();
    const state = await plan(loops, desired);
    assert.equal(state.plan.blockers.length, 1);
    assert.match(state.plan.blockers[0], /^segment 'Sunset' differs from the manifest, and the Loops API cannot change a segment\. Delete it in the Loops UI/);
    await assert.rejects(apply(loops, desired, state, OPTIONS), ApplyRefused);
  });

  test('should name the pending campaigns to the newsletter list that do not use the campaign segment', async () => {
    const { loops, desired } = await appliedReengagement();
    const segmentId = loops.segmentByName('Campaign audience').id;
    const missing = loops.addCampaign({ name: 'December news' });
    loops.addCampaign({ name: 'With the segment', status: 'Scheduled', audienceSegmentId: segmentId });
    loops.addCampaign({ name: 'Already sent', status: 'Sent' });
    loops.addCampaign({ name: 'Other list', mailingListId: 'list-other' });
    const noList = loops.addCampaign({ name: 'No list yet', mailingListId: null });
    const { notes } = (await plan(loops, desired)).plan;
    assert.deepEqual(notes.filter((note) => note.startsWith('campaign')), [
      `campaign 'December news' (${missing.url}) sends to the newsletter list without the segment 'Campaign audience': choose that segment as its audience in the Loops UI`,
      `campaign 'No list yet' (${noList.url}) has no mailing list: choose the newsletter list and the segment 'Campaign audience' in the Loops UI`,
    ]);
  });

  test('should block on a segment that names a workflow apply would create, before writing anything', async () => {
    const { loops, desired, workflow } = await appliedReengagement();
    loops.workflows.delete(workflow.id);
    const state = await plan(loops, desired);
    assert.deepEqual(
      state.plan.blockers.map((blocker) => blocker.split(',')[0]),
      ["segment 'Sunset' names a workflow that apply has yet to create", "segment 'Campaign audience' names a workflow that apply has yet to create"],
    );
    const writes = loops.writes.length;
    await assert.rejects(apply(loops, desired, state, OPTIONS), ApplyRefused);
    assert.equal(loops.writes.length, writes);
  });

  test('should rebuild a workflow whose trigger changed', async () => {
    const { loops, desired } = await appliedReengagement();
    const changed = structuredClone(desired);
    changed.workflows[0].trigger = { type: 'addedToList' };
    const state = await plan(loops, changed);
    assert.match(state.plan.changes[0], /^rebuild workflow 'Re-engagement: dormant' \(trigger: expected AddToListTrigger/);
    await apply(loops, changed, state, OPTIONS);
    assert.deepEqual((await plan(loops, changed)).plan.changes, []);
  });
});
