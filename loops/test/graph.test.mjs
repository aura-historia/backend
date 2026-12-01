import assert from 'node:assert/strict';
import { describe, test } from 'node:test';

import { compareGraphs, desiredGraph, flatten, normalizeFilter } from '../src/graph.mjs';
import { describeWithRecord, readRecord } from '../src/record.mjs';

const LANGUAGES = { languages: ['de', 'en', 'fr'], defaultLanguage: 'en' };
const audience = (value) => ({ match: 'all', conditions: [{ key: 'searchAlertCount', operator: 'equals', value }] });

/** The tree readLiveGraph would return for a workflow apply built from `tree`. */
function liveCopy(tree) {
  const config = {
    SendEmailAction: () => ({ emailMessageId: `message:${tree.path}` }),
    AudienceFilter: () => ({ ...tree.config, audienceFilter: normalizeFilter(tree.config.audienceFilter) }),
  }[tree.type];
  return {
    id: `id:${tree.path}`,
    type: tree.type,
    config: config ? config() : structuredClone(tree.config),
    children: tree.children.map(liveCopy),
  };
}

describe('the desired graph', () => {
  test('should put a branch with one filter per variant into each lane of a multi-email workflow', () => {
    const tree = desiredGraph({ day: 0, initialWait: { amount: 15, unit: 'm' }, emails: [{ key: 'a', audience: audience(0) }, { key: 'b', audience: null }] }, LANGUAGES);
    assert.deepEqual(
      flatten(tree).map((node) => `${node.path} ${node.type}`),
      [
        'trigger AddToListTrigger',
        'trigger/wait TimerAction',
        'trigger/wait/lanes BranchNode',
        'trigger/wait/lanes/de AudienceFilter',
        'trigger/wait/lanes/de/variants BranchNode',
        'trigger/wait/lanes/de/variants/variant-a AudienceFilter',
        'trigger/wait/lanes/de/variants/variant-a/email-a SendEmailAction',
        'trigger/wait/lanes/de/variants/variant-b AudienceFilter',
        'trigger/wait/lanes/de/variants/variant-b/email-b SendEmailAction',
        'trigger/wait/lanes/fr AudienceFilter',
        'trigger/wait/lanes/fr/variants BranchNode',
        'trigger/wait/lanes/fr/variants/variant-a AudienceFilter',
        'trigger/wait/lanes/fr/variants/variant-a/email-a SendEmailAction',
        'trigger/wait/lanes/fr/variants/variant-b AudienceFilter',
        'trigger/wait/lanes/fr/variants/variant-b/email-b SendEmailAction',
        'trigger/wait/lanes/en AudienceFilter',
        'trigger/wait/lanes/en/variants BranchNode',
        'trigger/wait/lanes/en/variants/variant-a AudienceFilter',
        'trigger/wait/lanes/en/variants/variant-a/email-a SendEmailAction',
        'trigger/wait/lanes/en/variants/variant-b AudienceFilter',
        'trigger/wait/lanes/en/variants/variant-b/email-b SendEmailAction',
      ],
    );
  });

  test('should send an email without an audience straight after its language filter', () => {
    const tree = desiredGraph({ day: 2, initialWait: null, emails: [{ key: 'a', audience: null }] }, LANGUAGES);
    const lane = tree.children[0].children[0].children[0];
    assert.deepEqual([lane.path, lane.children[0].type], ['trigger/day/lanes/de', 'SendEmailAction']);
  });
});

describe('comparing graphs', () => {
  const tree = desiredGraph({ day: 2, initialWait: null, emails: [{ key: 'a', audience: audience(0) }] }, LANGUAGES);

  test('should pair every desired email with its live email message', () => {
    const result = compareGraphs(tree, liveCopy(tree));
    assert.equal(result.mismatch, null);
    assert.deepEqual(result.updates, []);
    assert.deepEqual(
      result.emails.map((email) => [email.language, email.emailMessageId]),
      [
        ['de', 'message:trigger/day/lanes/de/audience/email-a'],
        ['fr', 'message:trigger/day/lanes/fr/audience/email-a'],
        ['en', 'message:trigger/day/lanes/en/audience/email-a'],
      ],
    );
  });

  test('should compare a filter value Loops returns as a string equal to the manifest number', () => {
    const condition = (value) => ({ match: 'all', conditions: [{ type: 'property', key: 'searchAlertCount', operator: 'equals', value }] });
    assert.deepEqual(normalizeFilter(condition('0')), normalizeFilter(condition(0)));
    assert.equal(normalizeFilter(null), null);
  });

  test('should list a changed setting as an update and a changed shape as a mismatch', () => {
    const live = liveCopy(tree);
    live.children[0].config.amount = 3;
    assert.deepEqual(compareGraphs(tree, live).updates.map((update) => update.path), ['trigger/day']);
    live.children[0].children[0].children.pop();
    assert.match(compareGraphs(tree, live).mismatch, /^trigger\/day\/lanes: expected BranchNode with 3 next node\(s\), found BranchNode with 2$/);
  });
});

describe('the apply record', () => {
  test('should round-trip through a description', () => {
    const record = { key: 'welcome', graph: 'abc', emails: { m1: ['rev-1', 'hash'] } };
    assert.deepEqual(readRecord(describeWithRecord(record)), { v: 1, ...record });
  });

  test('should read a description without a record as none, and reject a damaged one', () => {
    assert.equal(readRecord('A workflow someone made by hand'), null);
    assert.throws(() => readRecord('notice\n\naura-loops-record:{"v":1,'), /not valid JSON/);
  });
});
