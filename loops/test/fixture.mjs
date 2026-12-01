// Builds a throwaway loops/ directory: the repo's manifest and footers, plus the workflows and
// emails a test needs.

import { cpSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const REPO_LOOPS = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
export const LANGUAGES = ['de', 'en', 'es', 'fr', 'it'];

export const WELCOME = {
  key: 'welcome',
  name: 'Welcome',
  day: 0,
  initialWait: { amount: 15, unit: 'm' },
  emails: [
    {
      key: 'welcome-account-with-alert',
      audience: {
        match: 'all',
        conditions: [
          { key: 'auraUserId', operator: 'notEmpty' },
          { key: 'searchAlertCount', operator: 'greaterThan', value: 0 },
        ],
      },
    },
    { key: 'welcome-account-without-alert', audience: { match: 'all', conditions: [{ key: 'auraUserId', operator: 'notEmpty' }] } },
    { key: 'welcome-newsletter' },
  ],
};

export const SEARCH_ALERTS = {
  key: 'feature-search-alerts',
  name: 'Feature: search alerts',
  feature: true,
  day: 2,
  emails: [
    { key: 'feature-search-alerts', audience: { match: 'all', conditions: [{ key: 'searchAlertCount', operator: 'equals', value: 0 }] } },
  ],
};

export const RATE_MATCHES = {
  key: 'feature-rate-matches',
  name: 'Feature: rate your matches',
  feature: true,
  day: 4,
  emails: [
    {
      key: 'feature-rate-matches',
      audience: {
        match: 'all',
        conditions: [
          { key: 'searchAlertCount', operator: 'greaterThan', value: 0 },
          { key: 'ratedMatchCount', operator: 'equals', value: 0 },
        ],
      },
    },
  ],
};

/** A re-engagement workflow: started by a change of the engagement stage, sent outside the sunset segment. */
export const DORMANT = {
  key: 'reengagement-dormant',
  name: 'Re-engagement: dormant',
  trigger: { property: 'engagement', from: 'ACTIVE', to: 'DORMANT' },
  day: 0,
  emails: [
    {
      key: 'reengagement-dormant',
      audience: { segment: 'campaign-audience', match: 'all', conditions: [{ key: 'auraUserId', operator: 'notEmpty' }] },
    },
  ],
};

export const SUNSET = {
  key: 'sunset',
  name: 'Sunset',
  audience: {
    match: 'all',
    conditions: [
      { key: 'engagement', operator: 'equals', value: 'LAPSED' },
      { activity: 'opened', workflow: 'reengagement-dormant', negate: true },
    ],
  },
};

export const CAMPAIGN_AUDIENCE = { key: 'campaign-audience', name: 'Campaign audience', complementOf: 'sunset' };

/** The re-engagement workflow with its segments, as `writeFixture` takes them. */
export const REENGAGEMENT = { workflows: [DORMANT], segments: [SUNSET, CAMPAIGN_AUDIENCE], campaignSegment: 'campaign-audience' };

/** A search link the way emails write it: in the email's language, with its UTM parameters. */
export function webappLink(emailKey, language, page = 'search') {
  return `https://aura-historia.com/${language}/${page}?utm_source=loops&amp;utm_medium=email&amp;utm_campaign=onboarding&amp;utm_content=${emailKey}`;
}

export function emailFile(emailKey, language, { subject, body } = {}) {
  return [
    '---',
    `subject: ${subject ?? `${emailKey} (${language})`}`,
    `previewText: Preview of ${emailKey} in ${language}`,
    'fallback.firstName: there',
    '---',
    `<H1>Hello {contact.firstName}</H1>`,
    `<Paragraph>${body ?? `${emailKey} in ${language}`}</Paragraph>`,
    `<Button href="${webappLink(emailKey, language)}">Search</Button>`,
    '',
  ].join('\n');
}

/**
 * Writes a loops/ directory with the given workflows and segments, and an email file per email
 * and language.
 */
export function writeFixture({ workflows = [], segments = [], campaignSegment, skip = [], files = {} } = {}) {
  const root = mkdtempSync(path.join(tmpdir(), 'loops-fixture-'));
  cpSync(path.join(REPO_LOOPS, 'footers'), path.join(root, 'footers'), { recursive: true });
  const { segments: _segments, campaignSegment: _campaignSegment, ...manifest } = JSON.parse(readFileSync(path.join(REPO_LOOPS, 'manifest.json'), 'utf8'));
  writeFileSync(path.join(root, 'manifest.json'), JSON.stringify({ ...manifest, workflows, segments, campaignSegment }, null, 2));
  for (const workflow of workflows) {
    for (const email of workflow.emails) {
      for (const language of LANGUAGES) {
        const file = `emails/${email.key}/${language}.lmx`;
        if (skip.includes(file)) continue;
        mkdirSync(path.join(root, 'emails', email.key), { recursive: true });
        writeFileSync(path.join(root, file), emailFile(email.key, language));
      }
    }
  }
  for (const [file, text] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
    writeFileSync(path.join(root, file), text);
  }
  return root;
}
