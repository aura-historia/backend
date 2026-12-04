import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';

import { parseEmailFile } from '../src/content.mjs';
import { ManifestError, loadManifest } from '../src/manifest.mjs';
import {
  CAMPAIGN_AUDIENCE,
  DORMANT,
  RATE_MATCHES,
  REENGAGEMENT,
  REPO_LOOPS,
  SEARCH_ALERTS,
  SUNSET,
  WELCOME,
  emailFile,
  webappLink,
  writeFixture,
} from './fixture.mjs';

function problemsOf(root) {
  try {
    loadManifest(root);
  } catch (error) {
    assert.ok(error instanceof ManifestError, error.message);
    return error.problems;
  }
  return [];
}

function withManifest(root, change) {
  const file = path.join(root, 'manifest.json');
  writeFileSync(file, JSON.stringify(change(JSON.parse(readFileSync(file, 'utf8')))));
  return root;
}

describe('the Loops length limits', () => {
  test('should reject a workflow whose apply record would not fit its Loops description', () => {
    const key = `welcome-${'x'.repeat(67)}`;
    const root = writeFixture({ workflows: [{ ...WELCOME, key }] });
    assert.deepEqual(problemsOf(root), [
      `workflow '${key}': its apply record would take 257 characters, more than the 255 a Loops workflow description holds; use fewer emails or a shorter key`,
    ]);
  });

  test('should reject a segment description that does not fit with the managed notice', () => {
    const root = writeFixture({ ...REENGAGEMENT, segments: [{ ...SUNSET, description: 'x'.repeat(900) }, CAMPAIGN_AUDIENCE] });
    assert.deepEqual(problemsOf(root), [
      "segment 'sunset': the description, with the managed notice apply adds, is longer than Loops' 1000 characters",
    ]);
  });
});

describe('the repository manifest', () => {
  test('should be valid', () => {
    const desired = loadManifest(REPO_LOOPS);
    assert.deepEqual(desired.languages, ['de', 'en', 'es', 'fr', 'it']);
    assert.equal(desired.defaultLanguage, 'en');
  });

  test('should declare the lifecycle properties the backend writes', () => {
    const keys = loadManifest(REPO_LOOPS).properties.map((property) => property.key);
    for (const key of ['auraUserId', 'language', 'accountCreatedAt', 'tier', 'searchAlertCount', 'ratedMatchCount', 'watchlistCount', 'engagement']) {
      assert.ok(keys.includes(key), key);
    }
  });

  test('should send feature emails only to account holders', () => {
    const features = loadManifest(REPO_LOOPS).workflows.filter((workflow) => workflow.feature);
    assert.ok(features.length > 0);
    for (const email of features.flatMap((workflow) => workflow.emails)) {
      assert.equal(email.audience?.match, 'all', email.key);
      assert.ok(
        email.audience.conditions.some((condition) => condition.key === 'auraUserId' && condition.operator === 'notEmpty'),
        `${email.key} must require auraUserId: newsletter-only subscribers get the welcome and no reminder`,
      );
    }
  });

  test('should leave sunset contacts out of every re-engagement email and of campaigns', () => {
    const desired = loadManifest(REPO_LOOPS);
    const campaignSegment = desired.segments.find((segment) => segment.key === desired.campaignSegment);
    assert.equal(campaignSegment.complementOf, 'sunset');
    const reengagement = desired.workflows.filter((workflow) => workflow.trigger.type === 'propertyChanged');
    assert.deepEqual(
      reengagement.map((workflow) => [workflow.key, workflow.trigger.from, workflow.trigger.to]),
      [
        ['reengagement-dormant', 'ACTIVE', 'DORMANT'],
        ['reengagement-lapsed', 'DORMANT', 'LAPSED'],
      ],
    );
    for (const email of reengagement.flatMap((workflow) => workflow.emails)) {
      assert.equal(email.audience?.segment, desired.campaignSegment, `${email.key} must leave sunset contacts out`);
    }
  });

  test('should draw every email with the same Loops style', () => {
    const styles = new Set();
    for (const email of loadManifest(REPO_LOOPS).workflows.flatMap((workflow) => workflow.emails)) {
      for (const [language, content] of Object.entries(email.content)) {
        const style = content.lmx.split('\n')[0];
        assert.match(style, /^<Style [^>]*\/>$/, `${email.key}/${language} starts with its <Style>`);
        styles.add(style);
      }
    }
    assert.equal(styles.size, 1);
  });
});

describe('every email exists in every language', () => {
  test('should accept a workflow whose emails exist in all five languages', () => {
    assert.deepEqual(problemsOf(writeFixture({ workflows: [WELCOME, SEARCH_ALERTS] })), []);
  });

  test('should report a missing language file', () => {
    const problems = problemsOf(writeFixture({ workflows: [SEARCH_ALERTS], skip: ['emails/feature-search-alerts/it.lmx'] }));
    assert.deepEqual(problems, ['emails/feature-search-alerts/it.lmx is missing: every email exists in every language']);
  });

  test('should report a file in a language the manifest does not list', () => {
    const root = writeFixture({ workflows: [SEARCH_ALERTS], files: { 'emails/feature-search-alerts/pt.lmx': emailFile('x', 'pt') } });
    assert.deepEqual(problemsOf(root), ['emails/feature-search-alerts/pt.lmx is not an email of a manifest language']);
  });

  test('should report an email directory no workflow uses', () => {
    const root = writeFixture({ files: { 'emails/orphan/en.lmx': emailFile('orphan', 'en') } });
    assert.deepEqual(problemsOf(root), ['emails/orphan is not used by any workflow']);
  });

  test('should report an empty footer', () => {
    const root = writeFixture();
    writeFileSync(path.join(root, 'footers', 'fr.lmx'), '');
    assert.deepEqual(problemsOf(root), ['footers/fr.lmx: the footer is empty']);
  });
});

describe('every variable is a known property', () => {
  const withBody = (body) =>
    writeFixture({ workflows: [SEARCH_ALERTS], files: { 'emails/feature-search-alerts/de.lmx': emailFile('feature-search-alerts', 'de', { body }) } });

  test('should accept declared and built-in contact properties', () => {
    assert.deepEqual(problemsOf(withBody('{contact.searchAlertCount} alerts for {contact.email}')), []);
  });

  test('should report an undeclared contact property', () => {
    assert.deepEqual(problemsOf(withBody('{contact.favouriteEra}')), [
      'emails/feature-search-alerts/de.lmx: {contact.favouriteEra} is not a known contact property',
    ]);
  });

  test('should report event properties, data variables and unprefixed placeholders', () => {
    assert.deepEqual(problemsOf(withBody('{event.orderId} {data.link} {firstName}')), [
      'emails/feature-search-alerts/de.lmx: {event.orderId} is not a contact property; workflow emails use {contact.<property>} only',
      'emails/feature-search-alerts/de.lmx: {data.link} is not a contact property; workflow emails use {contact.<property>} only',
      'emails/feature-search-alerts/de.lmx: {firstName} is not a contact property; workflow emails use {contact.<property>} only',
    ]);
  });

  test('should check the subject and the preview text too', () => {
    const text = emailFile('feature-search-alerts', 'de', { subject: 'Hi {contact.nickname}' });
    const root = writeFixture({ workflows: [SEARCH_ALERTS], files: { 'emails/feature-search-alerts/de.lmx': text } });
    assert.deepEqual(problemsOf(root), ['emails/feature-search-alerts/de.lmx: {contact.nickname} is not a known contact property']);
  });

  test('should report an audience filter on an unknown property or with a wrong operator or value', () => {
    const workflow = {
      ...SEARCH_ALERTS,
      emails: [
        {
          key: 'feature-search-alerts',
          audience: {
            match: 'all',
            conditions: [
              { key: 'plan', operator: 'equals', value: 'FREE' },
              { key: 'searchAlertCount', operator: 'contains', value: '1' },
              { key: 'tier', operator: 'equals', value: 'GOLD' },
              { key: 'watchlistCount', operator: 'equals', value: '0' },
            ],
          },
        },
      ],
    };
    assert.deepEqual(problemsOf(writeFixture({ workflows: [workflow] })), [
      "workflow 'feature-search-alerts': email 'feature-search-alerts': audience property 'plan' is not a known contact property",
      "workflow 'feature-search-alerts': email 'feature-search-alerts': operator 'contains' does not apply to number property 'searchAlertCount'",
      "workflow 'feature-search-alerts': email 'feature-search-alerts': 'GOLD' is not a value of 'tier' (FREE, PRO, ULTIMATE)",
      "workflow 'feature-search-alerts': email 'feature-search-alerts': 'watchlistCount' equals needs a number value",
    ]);
  });
});

describe('webapp links open the email language and carry UTM parameters', () => {
  const withLink = (href) =>
    writeFixture({
      workflows: [SEARCH_ALERTS],
      files: { 'emails/feature-search-alerts/de.lmx': emailFile('feature-search-alerts', 'de', { body: `<Link href="${href}">x</Link>` }) },
    });
  const utm = 'utm_source=loops&amp;utm_medium=email&amp;utm_campaign=onboarding&amp;utm_content=feature-search-alerts';

  test('should accept a localized link with every UTM parameter, also before a fragment', () => {
    assert.deepEqual(problemsOf(withLink(`https://aura-historia.com/de?${utm}#pricing`)), []);
    assert.deepEqual(problemsOf(withLink(webappLink('feature-search-alerts', 'de', 'me/search-filters'))), []);
  });

  test('should leave links outside the webapp alone', () => {
    assert.deepEqual(problemsOf(withLink('mailto:contact@aura-historia.com')), []);
    assert.deepEqual(problemsOf(withLink('https://example.com/a?b=c&amp;d=e')), []);
  });

  test('should report a link into another language, without a language or on another webapp host', () => {
    const hrefs = [
      `https://aura-historia.com/en/search?${utm}`,
      `https://aura-historia.com/search?${utm}`,
      `https://www.aura-historia.com/de/search?${utm}`,
      `http://aura-historia.com/de/search?${utm}`,
    ];
    assert.deepEqual(
      hrefs.map((href) => problemsOf(withLink(href))),
      hrefs.map((href) => [`emails/feature-search-alerts/de.lmx: link '${href}' must open the de webapp (https://aura-historia.com/de/…)`]),
    );
  });

  test('should report a link that is not absolute', () => {
    const hrefs = [`/de/search?${utm}`, `aura-historia.com/de/search?${utm}`, `//aura-historia.com/de/search?${utm}`];
    assert.deepEqual(
      hrefs.map((href) => problemsOf(withLink(href))),
      hrefs.map((href) => [`emails/feature-search-alerts/de.lmx: link '${href}' must be an absolute URL`]),
    );
  });

  test('should accept a link that is a whole contact variable', () => {
    assert.deepEqual(problemsOf(withLink('{contact.email}')), []);
  });

  test('should report a missing UTM parameter, the UTM content of another email or a repeated one', () => {
    const hrefs = [
      'https://aura-historia.com/de/search?utm_source=loops',
      'https://aura-historia.com/de/search?utm_source=loops&amp;utm_medium=email&amp;utm_campaign=onboarding&amp;utm_content=welcome',
      `https://aura-historia.com/de/search?${utm}&amp;utm_content=welcome`,
    ];
    assert.deepEqual(
      hrefs.map((href) => problemsOf(withLink(href))),
      hrefs.map((href) => [
        `emails/feature-search-alerts/de.lmx: link '${href}' must carry utm_source=loops, utm_medium=email, a utm_campaign and utm_content=feature-search-alerts, each once`,
      ]),
    );
  });

  test('should report an ampersand not written as &amp;', () => {
    const hrefs = ['https://aura-historia.com/de/search?utm_source=loops&utm_medium=email', 'https://aura-historia.com/de/search?a=1&#38;b=2'];
    assert.deepEqual(
      hrefs.map((href) => problemsOf(withLink(href))),
      hrefs.map((href) => [`emails/feature-search-alerts/de.lmx: link '${href}' must write '&' as '&amp;'`]),
    );
  });
});

describe('font sizes stay within what Loops compiles', () => {
  test('should report a font size outside 12 to 64 in an email or a footer', () => {
    const root = writeFixture({
      workflows: [SEARCH_ALERTS],
      files: {
        'emails/feature-search-alerts/de.lmx': emailFile('feature-search-alerts', 'de', {
          body: '<Paragraph fontSize="11">Klein</Paragraph>\n<H1 fontSize="72">Groß</H1>\n<Paragraph fontSize="12">Gut</Paragraph>',
        }),
      },
    });
    writeFileSync(path.join(root, 'footers', 'fr.lmx'), readFileSync(path.join(root, 'footers', 'fr.lmx'), 'utf8').replace('fontSize="12"', 'fontSize="10"'));
    assert.deepEqual(problemsOf(root), [
      'footers/fr.lmx: fontSize="10" must be between 12 and 64',
      'emails/feature-search-alerts/de.lmx: fontSize="11" must be between 12 and 64',
      'emails/feature-search-alerts/de.lmx: fontSize="72" must be between 12 and 64',
    ]);
  });
});

describe('feature emails are at least two days apart', () => {
  test('should accept feature emails two days apart', () => {
    assert.deepEqual(problemsOf(writeFixture({ workflows: [SEARCH_ALERTS, RATE_MATCHES] })), []);
  });

  test('should report feature emails one day apart', () => {
    const root = writeFixture({ workflows: [SEARCH_ALERTS, { ...RATE_MATCHES, day: 3 }] });
    assert.deepEqual(problemsOf(root), [
      "feature emails 'feature-search-alerts' (day 2) and 'feature-rate-matches' (day 3) are less than 2 days apart",
    ]);
  });

  test('should report feature emails on the same day', () => {
    const root = writeFixture({ workflows: [SEARCH_ALERTS, { ...RATE_MATCHES, day: 2 }] });
    assert.equal(problemsOf(root).length, 1);
  });

  test('should count the initial wait towards the day an email is sent', () => {
    const root = writeFixture({ workflows: [{ ...SEARCH_ALERTS, initialWait: { amount: 3, unit: 'd' } }, RATE_MATCHES] });
    assert.deepEqual(problemsOf(root), [
      "feature emails 'feature-rate-matches' (day 4) and 'feature-search-alerts' (day 5) are less than 2 days apart",
    ]);
  });

  test('should not space the welcome, which is not a feature email', () => {
    const root = writeFixture({ workflows: [{ ...WELCOME, day: 1 }, SEARCH_ALERTS] });
    assert.deepEqual(problemsOf(root), []);
  });
});

describe('workflow rules', () => {
  test('should require an audience on every variant but the last', () => {
    const workflow = { ...WELCOME, emails: [{ key: 'welcome-newsletter' }, WELCOME.emails[0]] };
    const root = writeFixture({ workflows: [workflow] });
    assert.deepEqual(problemsOf(root), [
      "workflow 'welcome': email 'welcome-newsletter': needs an audience, because contacts take the first variant they match",
    ]);
  });

  test('should report an email used by two workflows', () => {
    const copy = { ...SEARCH_ALERTS, key: 'copy', name: 'Copy', feature: false };
    assert.deepEqual(problemsOf(writeFixture({ workflows: [SEARCH_ALERTS, copy] })), [
      "workflow 'copy': email 'feature-search-alerts': is used by more than one workflow or twice",
    ]);
  });

  test('should report a footer without the unsubscribe link', () => {
    const root = writeFixture({ files: { 'footers/de.lmx': '<Paragraph>{system.company_name} {system.company_address}</Paragraph>' } });
    assert.deepEqual(problemsOf(root), ['footers/de.lmx: must link to {system.unsubscribe_link}']);
  });

  test('should report a contact property a footer cannot use', () => {
    const lmx = '<Paragraph>{contact.firstName} {system.company_name} {system.company_address} <Link href="{system.unsubscribe_link}">x</Link></Paragraph>';
    assert.deepEqual(problemsOf(writeFixture({ files: { 'footers/de.lmx': lmx } })), ['footers/de.lmx: footers cannot use {contact.firstName}']);
  });

  test('should report a sender address with a domain', () => {
    const root = withManifest(writeFixture(), (manifest) => ({ ...manifest, sender: { ...manifest.sender, fromEmail: 'news@example.com' } }));
    assert.deepEqual(problemsOf(root), ['sender.fromEmail is the local part only; Loops adds the sending domain']);
  });
});

describe('segments', () => {
  test('should derive a complement that matches any negated condition, also contacts without the property', () => {
    const desired = loadManifest(writeFixture(REENGAGEMENT));
    assert.deepEqual(desired.segments.find((segment) => segment.key === 'campaign-audience').audience, {
      segment: null,
      match: 'any',
      conditions: [
        { key: 'engagement', operator: 'notEquals', value: 'LAPSED' },
        { key: 'engagement', operator: 'empty' },
        { activity: 'opened', workflow: 'reengagement-dormant', negate: false },
      ],
    });
  });

  test('should report a complement it cannot derive', () => {
    const anyMatch = { ...SUNSET, audience: { ...SUNSET.audience, match: 'any' } };
    const greater = { ...SUNSET, audience: { match: 'all', conditions: [{ key: 'searchAlertCount', operator: 'greaterThan', value: 0 }] } };
    assert.deepEqual(
      [anyMatch, greater].map((sunset) => problemsOf(writeFixture({ ...REENGAGEMENT, segments: [sunset, CAMPAIGN_AUDIENCE] }))),
      [
        ["segment 'campaign-audience': complementOf needs a segment that matches all its conditions"],
        ["segment 'campaign-audience': cannot negate 'searchAlertCount' greaterThan; use equals, empty or notEmpty"],
      ],
    );
  });

  test('should report a reference to an unknown workflow or segment', () => {
    const sunset = { ...SUNSET, audience: { match: 'all', conditions: [{ activity: 'opened', workflow: 'reengagement-gone' }] } };
    const dormant = { ...DORMANT, emails: [{ ...DORMANT.emails[0], audience: { segment: 'everyone' } }] };
    const root = writeFixture({ workflows: [dormant], segments: [sunset, CAMPAIGN_AUDIENCE], campaignSegment: 'nobody' });
    assert.deepEqual(problemsOf(root), [
      "workflow 'reengagement-dormant': email 'reengagement-dormant': audience.segment 'everyone' is not a declared segment",
      "segment 'sunset': activity workflow 'reengagement-gone' is not a manifest workflow",
      "campaignSegment 'nobody' is not a declared segment",
    ]);
  });
});

describe('workflow triggers', () => {
  test('should report a stage change between values the property does not have', () => {
    const dormant = { ...DORMANT, trigger: { property: 'engagement', from: 'ACTIVE', to: 'ASLEEP' } };
    assert.deepEqual(problemsOf(writeFixture({ ...REENGAGEMENT, workflows: [dormant] })), [
      "workflow 'reengagement-dormant': trigger.to must be a value of 'engagement' (ACTIVE, DORMANT, LAPSED)",
    ]);
  });

  test('should report a feature email with another trigger than joining the list', () => {
    const feature = { ...SEARCH_ALERTS, trigger: DORMANT.trigger };
    assert.deepEqual(problemsOf(writeFixture({ workflows: [feature] })), [
      "workflow 'feature-search-alerts': a feature email counts its day from joining the list, so it cannot have another trigger",
    ]);
  });
});

describe('email files', () => {
  test('should read the subject, preview text, fallbacks and body', () => {
    const email = parseEmailFile(emailFile('welcome', 'en', { subject: 'Welcome: start here' }), 'welcome/en.lmx');
    assert.equal(email.subject, 'Welcome: start here');
    assert.equal(email.previewText, 'Preview of welcome in en');
    assert.deepEqual(email.fallbacks, { firstName: 'there' });
    assert.match(email.lmx, /^<H1>Hello \{contact.firstName\}<\/H1>/);
  });

  test('should reject a file without front matter or with an unknown key', () => {
    assert.throws(() => parseEmailFile('<Paragraph>x</Paragraph>', 'a.lmx'), /must start with a '---' front matter block/);
    assert.throws(() => parseEmailFile('---\nsubject: a\npreviewText: b\nfrom: c\n---\n<Paragraph>x</Paragraph>', 'a.lmx'), /unknown front matter key 'from'/);
    assert.throws(() => parseEmailFile('---\nsubject: a\n---\n<Paragraph>x</Paragraph>', 'a.lmx'), /'previewText' is missing/);
  });
});
