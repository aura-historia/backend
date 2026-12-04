// Loads loops/manifest.json with the email and footer files it names, and validates the whole
// set before anything talks to Loops. Every rule here is checked offline, in pull requests.

import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';

import { parseEmailFile, parseFooterFile, placeholders } from './content.mjs';
import { LOOPS_LIMITS, managedDescription, workflowRecordLength } from './record.mjs';

export class ManifestError extends Error {
  constructor(problems) {
    super(`the Loops manifest is invalid:\n${problems.map((problem) => `  - ${problem}`).join('\n')}`);
    this.problems = problems;
  }
}

/** Loops' own contact properties, which emails and filters may use without declaring them. */
export const BUILT_IN_PROPERTIES = Object.freeze({
  email: 'string',
  firstName: 'string',
  lastName: 'string',
  notes: 'string',
  source: 'string',
  userGroup: 'string',
  userId: 'string',
  subscribed: 'boolean',
  createdAt: 'date',
});

const PROPERTY_TYPES = new Set(['string', 'number', 'boolean', 'date']);
const TIMER_UNITS = new Set(['m', 'h', 'd']);
const KEY = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const PROPERTY_KEY = /^[a-z][A-Za-z0-9]*$/;
const LANGUAGE = /^[a-z]{2}$/;
const MINIMUM_DAYS_BETWEEN_FEATURE_EMAILS = 2;
const ACTIVITIES = new Set(['sent', 'opened', 'clicked']);
const WEBAPP_HOST = 'aura-historia.com';

/** Audience filter operators per property type, and whether each one takes a value. */
const OPERATORS = Object.freeze({
  string: { equals: true, notEquals: true, contains: true, notContains: true, empty: false, notEmpty: false },
  number: { equals: true, notEquals: true, greaterThan: true, lessThan: true, empty: false, notEmpty: false },
  boolean: { isTrue: false, isFalse: false },
  date: { after: true, before: true, dateEmpty: false, dateNotEmpty: false },
});

const FOOTER_VARIABLES = new Set([
  'system.company_name',
  'system.company_address',
  'system.mailing_list_name',
  'system.unsubscribe_link',
  'contact.email',
]);
const REQUIRED_FOOTER_TEXT = ['{system.company_name}', '{system.company_address}'];
const UNSUBSCRIBE_HREF = /href="\{system\.unsubscribe_link\}"/;

/** Reads and validates the manifest under `root`, returning the desired Loops content. */
export function loadManifest(root) {
  const manifestPath = path.join(root, 'manifest.json');
  let raw;
  try {
    raw = JSON.parse(readFileSync(manifestPath, 'utf8'));
  } catch (error) {
    throw new ManifestError([`manifest.json cannot be read: ${error.message}`]);
  }
  return validateManifest(raw, root);
}

/** Validates a parsed manifest against the files under `root`. Throws a {@link ManifestError}. */
export function validateManifest(raw, root) {
  const problems = [];
  const report = (problem) => problems.push(problem);

  const languages = validateLanguages(raw, report);
  const properties = validateProperties(raw.properties, report);
  const knownProperties = new Map([...Object.entries(BUILT_IN_PROPERTIES), ...properties.map((p) => [p.key, p.type])]);
  const enumValues = new Map(properties.filter((p) => p.values).map((p) => [p.key, new Set(p.values)]));

  const sender = validateSender(raw.sender, report);
  const workflowGroup = requireText(raw.workflowGroup, 'workflowGroup', report);
  const previewContact = validatePreviewContact(raw.previewContact, knownProperties, report);
  const footers = validateFooters(raw.footers, languages, root, report);
  const context = {
    languages,
    knownProperties,
    enumValues,
    root,
    workflowKeys: declaredKeys(raw.workflows),
    segmentKeys: declaredKeys(raw.segments),
  };
  const workflows = validateWorkflows(raw.workflows, context, report);
  const segments = validateSegments(raw.segments, context, report);
  const campaignSegment = validateCampaignSegment(raw.campaignSegment, context, report);
  checkFeatureSpacing(workflows, report);
  checkNoStrayEmails(workflows, languages, root, report);

  if (problems.length > 0) throw new ManifestError(problems);
  return {
    languages: languages.all,
    defaultLanguage: languages.default,
    workflowGroup,
    sender,
    previewContact,
    properties,
    footers,
    workflows,
    segments,
    campaignSegment,
  };
}

/** The keys a list of manifest entries declares, so references can be checked in any order. */
function declaredKeys(raw) {
  return new Set(Array.isArray(raw) ? raw.map((entry) => entry?.key).filter((key) => typeof key === 'string') : []);
}

function validateLanguages(raw, report) {
  const all = Array.isArray(raw.languages) ? raw.languages : [];
  if (all.length < 2) report('languages must list at least two languages: every workflow branches by language');
  for (const language of all) {
    if (!LANGUAGE.test(language)) report(`language '${language}' is not an ISO 639-1 code`);
  }
  if (new Set(all).size !== all.length) report('languages contains a duplicate');
  if (!all.includes(raw.defaultLanguage)) {
    report(`defaultLanguage '${raw.defaultLanguage}' is not one of the languages`);
  }
  return { all, default: raw.defaultLanguage };
}

function validateProperties(raw, report) {
  if (!Array.isArray(raw)) {
    report('properties must be a list');
    return [];
  }
  const seen = new Set();
  const properties = [];
  for (const property of raw) {
    const where = `property '${property?.key}'`;
    if (!PROPERTY_KEY.test(property?.key ?? '')) {
      report(`${where}: the key must be camelCase`);
      continue;
    }
    if (property.key in BUILT_IN_PROPERTIES) report(`${where}: is a Loops built-in property`);
    if (seen.has(property.key)) report(`${where}: is declared twice`);
    seen.add(property.key);
    if (!PROPERTY_TYPES.has(property.type)) report(`${where}: type must be one of ${[...PROPERTY_TYPES].join(', ')}`);
    if (property.values !== undefined) {
      const valid =
        property.type === 'string' &&
        Array.isArray(property.values) &&
        property.values.length > 0 &&
        property.values.every((value) => typeof value === 'string' && value !== '');
      if (!valid) report(`${where}: values must be a non-empty list of strings on a string property`);
    }
    properties.push({ key: property.key, type: property.type, ...(property.values ? { values: property.values } : {}) });
  }
  return properties;
}

function validateSender(raw, report) {
  const fromName = requireText(raw?.fromName, 'sender.fromName', report);
  const fromEmail = requireText(raw?.fromEmail, 'sender.fromEmail', report);
  if (fromEmail.includes('@')) report('sender.fromEmail is the local part only; Loops adds the sending domain');
  const replyToEmail = raw?.replyToEmail ?? '';
  if (typeof replyToEmail !== 'string' || (replyToEmail !== '' && !/^[^@\s]+@[^@\s]+$/.test(replyToEmail))) {
    report('sender.replyToEmail must be empty or an email address');
  }
  return { fromName, fromEmail, replyToEmail };
}

function validatePreviewContact(raw, knownProperties, report) {
  const contact = raw ?? {};
  for (const [key, value] of Object.entries(contact)) {
    if (!knownProperties.has(key)) report(`previewContact.${key} is not a known contact property`);
    if (typeof value !== 'string') report(`previewContact.${key} must be a string`);
  }
  return contact;
}

function validateFooters(raw, languages, root, report) {
  const name = requireText(raw?.name, 'footers.name', report);
  const placement = raw?.placement;
  if (placement !== 'inside' && placement !== 'below') report("footers.placement must be 'inside' or 'below'");
  const byLanguage = {};
  for (const language of languages.all) {
    const source = `footers/${language}.lmx`;
    const text = readOptional(path.join(root, source));
    if (text === null) {
      report(`${source} is missing`);
      continue;
    }
    try {
      const footer = parseFooterFile(text, source);
      checkFooterContent(footer.lmx, source, report);
      checkFontSizes(footer.lmx, source, report);
      byLanguage[language] = { name: `${name} (${language})`, lmx: footer.lmx };
    } catch (error) {
      report(error.message);
    }
  }
  for (const file of listFiles(path.join(root, 'footers'))) {
    if (!languages.all.some((language) => file === `${language}.lmx`)) report(`footers/${file} is not a footer of a manifest language`);
  }
  return { placement, byLanguage };
}

function checkFooterContent(lmx, source, report) {
  for (const placeholder of placeholders(lmx)) {
    if (!FOOTER_VARIABLES.has(placeholder.reference)) report(`${source}: footers cannot use {${placeholder.reference}}`);
  }
  for (const required of REQUIRED_FOOTER_TEXT) {
    if (!lmx.includes(required)) report(`${source}: must show ${required}`);
  }
  if (!UNSUBSCRIBE_HREF.test(lmx)) report(`${source}: must link to {system.unsubscribe_link}`);
}

function validateWorkflows(raw, context, report) {
  if (!Array.isArray(raw)) {
    report('workflows must be a list');
    return [];
  }
  const keys = new Set();
  const names = new Set();
  const emailKeys = new Set();
  const workflows = [];
  for (const workflow of raw) {
    const where = `workflow '${workflow?.key}'`;
    if (!KEY.test(workflow?.key ?? '')) {
      report(`${where}: the key must be kebab-case`);
      continue;
    }
    if (keys.has(workflow.key)) report(`${where}: is declared twice`);
    keys.add(workflow.key);
    const name = requireText(workflow.name, `${where}: name`, report);
    if (names.has(name)) report(`${where}: the name '${name}' is used twice`);
    names.add(name);
    if (!Number.isInteger(workflow.day) || workflow.day < 0 || workflow.day > 365) {
      report(`${where}: day must be a whole number of days from 0 to 365`);
    }
    if (workflow.feature !== undefined && typeof workflow.feature !== 'boolean') report(`${where}: feature must be true or false`);
    const trigger = validateTrigger(workflow.trigger, where, context, report);
    if (workflow.feature === true && trigger.type !== 'addedToList') {
      report(`${where}: a feature email counts its day from joining the list, so it cannot have another trigger`);
    }
    const initialWait = validateTimer(workflow.initialWait, `${where}: initialWait`, report);
    const emails = validateEmails(workflow, emailKeys, context, report);
    const recordLength = workflowRecordLength(workflow.key, emails.length * context.languages.all.length);
    if (recordLength > LOOPS_LIMITS.workflowDescription) {
      report(
        `${where}: its apply record would take ${recordLength} characters, more than the ${LOOPS_LIMITS.workflowDescription} ` +
          'a Loops workflow description holds; use fewer emails or a shorter key',
      );
    }
    workflows.push({
      key: workflow.key,
      name,
      feature: workflow.feature === true,
      trigger,
      day: workflow.day,
      initialWait,
      emails,
    });
  }
  return workflows;
}

/**
 * A workflow starts when a contact joins the list (the default, once per contact) or every time a
 * property with fixed values changes from one value to another.
 */
function validateTrigger(raw, where, context, report) {
  if (raw === undefined || raw === null) return { type: 'addedToList' };
  const allowed = context.enumValues.get(raw.property);
  if (!allowed) {
    report(`${where}: trigger.property must be a declared string property with values`);
    return { type: 'propertyChanged', property: raw.property, from: raw.from, to: raw.to };
  }
  for (const side of ['from', 'to']) {
    if (!allowed.has(raw[side])) report(`${where}: trigger.${side} must be a value of '${raw.property}' (${[...allowed].join(', ')})`);
  }
  if (raw.from === raw.to) report(`${where}: trigger.from and trigger.to must differ`);
  const unknown = Object.keys(raw).filter((key) => !['property', 'from', 'to'].includes(key));
  if (unknown.length > 0) report(`${where}: trigger takes property, from and to only, not ${unknown.join(', ')}`);
  return { type: 'propertyChanged', property: raw.property, from: raw.from, to: raw.to };
}

function validateTimer(raw, where, report) {
  if (raw === undefined || raw === null) return null;
  if (!Number.isInteger(raw.amount) || raw.amount <= 0 || !TIMER_UNITS.has(raw.unit)) {
    report(`${where} must be { "amount": <positive whole number>, "unit": "m" | "h" | "d" }`);
    return null;
  }
  return { amount: raw.amount, unit: raw.unit };
}

function validateEmails(workflow, emailKeys, context, report) {
  const where = `workflow '${workflow.key}'`;
  if (!Array.isArray(workflow.emails) || workflow.emails.length === 0) {
    report(`${where}: emails must list at least one email`);
    return [];
  }
  return workflow.emails.map((email, index) => {
    const emailWhere = `${where}: email '${email?.key}'`;
    if (!KEY.test(email?.key ?? '')) report(`${emailWhere}: the key must be kebab-case`);
    if (emailKeys.has(email?.key)) report(`${emailWhere}: is used by more than one workflow or twice`);
    emailKeys.add(email?.key);
    const isLastVariant = index === workflow.emails.length - 1;
    if (workflow.emails.length > 1 && !isLastVariant && !email.audience) {
      report(`${emailWhere}: needs an audience, because contacts take the first variant they match`);
    }
    const audience = email.audience ? validateAudience(email.audience, emailWhere, { ...context, segmentAllowed: true }, report) : null;
    return { key: email.key, audience, content: loadEmailContent(email.key, context, report) };
  });
}

/**
 * An audience is a list of conditions, and in a workflow it may also name a segment: Loops then
 * applies the conditions on top of the segment's filter.
 */
function validateAudience(raw, where, context, report) {
  const segment = raw.segment ?? null;
  if (segment !== null && !context.segmentAllowed) report(`${where}: a segment filter cannot name another segment`);
  if (segment !== null && !context.segmentKeys.has(segment)) report(`${where}: audience.segment '${segment}' is not a declared segment`);
  if (raw.conditions === undefined && segment !== null) return { segment, match: 'all', conditions: [] };
  if (raw.match !== 'all' && raw.match !== 'any') report(`${where}: audience.match must be 'all' or 'any'`);
  if (!Array.isArray(raw.conditions) || raw.conditions.length === 0) {
    report(`${where}: audience.conditions must list at least one condition`);
    return null;
  }
  const conditions = raw.conditions.map((condition) => validateCondition(condition, where, context, report));
  return { segment, match: raw.match, conditions };
}

function validateCondition(raw, where, context, report) {
  if (raw?.activity !== undefined) return validateActivityCondition(raw, where, context, report);
  const type = context.knownProperties.get(raw?.key);
  if (!type) {
    report(`${where}: audience property '${raw?.key}' is not a known contact property`);
    return raw;
  }
  const takesValue = OPERATORS[type][raw.operator];
  if (takesValue === undefined) {
    report(`${where}: operator '${raw.operator}' does not apply to ${type} property '${raw.key}'`);
    return raw;
  }
  if (!takesValue) {
    if (raw.value !== undefined) report(`${where}: operator '${raw.operator}' takes no value`);
    return { key: raw.key, operator: raw.operator };
  }
  const valid =
    (type === 'number' && typeof raw.value === 'number' && Number.isFinite(raw.value)) ||
    (type === 'string' && typeof raw.value === 'string') ||
    (type === 'date' && typeof raw.value === 'string' && !Number.isNaN(Date.parse(raw.value)));
  if (!valid) report(`${where}: '${raw.key}' ${raw.operator} needs a ${type} value`);
  const allowed = context.enumValues.get(raw.key);
  if (allowed && ['equals', 'notEquals'].includes(raw.operator) && !allowed.has(raw.value)) {
    report(`${where}: '${raw.value}' is not a value of '${raw.key}' (${[...allowed].join(', ')})`);
  }
  return { key: raw.key, operator: raw.operator, value: raw.value };
}

/** Whether a contact was sent, opened or clicked an email of a manifest workflow (`negate`: not). */
function validateActivityCondition(raw, where, context, report) {
  if (!ACTIVITIES.has(raw.activity)) report(`${where}: activity must be one of ${[...ACTIVITIES].join(', ')}`);
  if (!context.workflowKeys.has(raw.workflow)) report(`${where}: activity workflow '${raw.workflow}' is not a manifest workflow`);
  if (raw.negate !== undefined && typeof raw.negate !== 'boolean') report(`${where}: activity negate must be true or false`);
  return { activity: raw.activity, workflow: raw.workflow, negate: raw.negate === true };
}

/**
 * Segments are saved audiences in Loops. One declared with `complementOf` matches exactly the
 * contacts the other one does not: Loops cannot exclude a segment, so a campaign or workflow that
 * leaves one out targets its complement instead.
 */
function validateSegments(raw, context, report) {
  if (raw === undefined) return [];
  if (!Array.isArray(raw)) {
    report('segments must be a list');
    return [];
  }
  const keys = new Set();
  const names = new Set();
  const parsed = [];
  for (const segment of raw) {
    const where = `segment '${segment?.key}'`;
    if (!KEY.test(segment?.key ?? '')) {
      report(`${where}: the key must be kebab-case`);
      continue;
    }
    if (keys.has(segment.key)) report(`${where}: is declared twice`);
    keys.add(segment.key);
    const name = requireText(segment.name, `${where}: name`, report);
    if (names.has(name)) report(`${where}: the name '${name}' is used twice`);
    names.add(name);
    if (name.length > LOOPS_LIMITS.segmentName) report(`${where}: the name is longer than Loops' ${LOOPS_LIMITS.segmentName} characters`);
    if (segment.description !== undefined && typeof segment.description !== 'string') {
      report(`${where}: description must be a string`);
    } else if (managedDescription(segment.description).length > LOOPS_LIMITS.segmentDescription) {
      report(`${where}: the description, with the managed notice apply adds, is longer than Loops' ${LOOPS_LIMITS.segmentDescription} characters`);
    }
    if ((segment.audience === undefined) === (segment.complementOf === undefined)) {
      report(`${where}: needs either an audience or complementOf`);
      continue;
    }
    const audience = segment.audience ? validateAudience(segment.audience, where, { ...context, segmentAllowed: false }, report) : null;
    parsed.push({ key: segment.key, name, description: segment.description ?? '', audience, complementOf: segment.complementOf ?? null });
  }
  return parsed.map((segment) => (segment.complementOf ? complementSegment(segment, parsed, report) : segment));
}

/** Conditions whose negation is one condition or a pair of them, whatever Loops does with empty values. */
const NEGATIONS = {
  equals: (condition) => [
    { key: condition.key, operator: 'notEquals', value: condition.value },
    { key: condition.key, operator: 'empty' },
  ],
  empty: (condition) => [{ key: condition.key, operator: 'notEmpty' }],
  notEmpty: (condition) => [{ key: condition.key, operator: 'empty' }],
};

function complementSegment(segment, segments, report) {
  const where = `segment '${segment.key}'`;
  const source = segments.find((candidate) => candidate.key === segment.complementOf);
  if (!source?.audience) {
    report(`${where}: complementOf must name a segment with its own audience`);
    return segment;
  }
  if (source.audience.match !== 'all') {
    report(`${where}: complementOf needs a segment that matches all its conditions`);
    return segment;
  }
  const conditions = source.audience.conditions.flatMap((condition) => {
    if (condition.activity !== undefined) return [{ ...condition, negate: !condition.negate }];
    const negate = NEGATIONS[condition.operator];
    if (negate) return negate(condition);
    report(`${where}: cannot negate '${condition.key}' ${condition.operator}; use equals, empty or notEmpty`);
    return [];
  });
  return { ...segment, audience: { segment: null, match: 'any', conditions } };
}

function validateCampaignSegment(raw, context, report) {
  if (raw === undefined) return null;
  if (!context.segmentKeys.has(raw)) report(`campaignSegment '${raw}' is not a declared segment`);
  return raw;
}

function loadEmailContent(emailKey, context, report) {
  const content = {};
  if (!KEY.test(emailKey ?? '')) return content;
  for (const language of context.languages.all) {
    const source = `emails/${emailKey}/${language}.lmx`;
    const text = readOptional(path.join(context.root, source));
    if (text === null) {
      report(`${source} is missing: every email exists in every language`);
      continue;
    }
    try {
      const email = parseEmailFile(text, source);
      checkEmailVariables(email, source, context.knownProperties, report);
      checkWebappLinks(email.lmx, { emailKey, language, source }, report);
      checkFontSizes(email.lmx, source, report);
      content[language] = email;
    } catch (error) {
      report(error.message);
    }
  }
  return content;
}

function checkEmailVariables(email, source, knownProperties, report) {
  for (const text of [email.subject, email.previewText, email.lmx]) {
    for (const placeholder of placeholders(text)) {
      if (placeholder.prefix !== 'contact') {
        report(`${source}: {${placeholder.reference}} is not a contact property; workflow emails use {contact.<property>} only`);
      } else if (!knownProperties.has(placeholder.name)) {
        report(`${source}: {${placeholder.reference}} is not a known contact property`);
      }
    }
  }
  for (const key of Object.keys(email.fallbacks)) {
    if (!knownProperties.has(key)) report(`${source}: fallback.${key} is not a known contact property`);
  }
}

/**
 * Every link is absolute, since an email has no base URL to resolve a relative one against, or
 * is a whole variable. Links into the webapp open the email's language and carry each UTM
 * parameter that attributes a visit to this email exactly once. Other links, such as `mailto:`,
 * are left alone.
 */
function checkWebappLinks(lmx, { emailKey, language, source }, report) {
  for (const match of lmx.matchAll(/\bhref="([^"]*)"/g)) {
    const href = match[1];
    if (/^\{[^{}]+\}$/.test(href)) continue;
    if (/&(?!amp;)/.test(href)) {
      report(`${source}: link '${href}' must write '&' as '&amp;'`);
      continue;
    }
    const url = URL.parse(href.replaceAll('&amp;', '&'));
    if (url === null || (url.host === '' && url.protocol !== 'mailto:')) {
      report(`${source}: link '${href}' must be an absolute URL`);
      continue;
    }
    if (url.hostname !== WEBAPP_HOST && url.hostname !== `www.${WEBAPP_HOST}`) continue;
    const inLanguage = url.pathname === `/${language}` || url.pathname.startsWith(`/${language}/`);
    if (url.protocol !== 'https:' || url.hostname !== WEBAPP_HOST || !inLanguage) {
      report(`${source}: link '${href}' must open the ${language} webapp (https://${WEBAPP_HOST}/${language}/…)`);
    }
    const utm = (key) => {
      const values = url.searchParams.getAll(key);
      return values.length === 1 ? values[0] : null;
    };
    if (utm('utm_source') !== 'loops' || utm('utm_medium') !== 'email' || !utm('utm_campaign') || utm('utm_content') !== emailKey) {
      report(`${source}: link '${href}' must carry utm_source=loops, utm_medium=email, a utm_campaign and utm_content=${emailKey}, each once`);
    }
  }
}

/** Loops refuses to compile a block font size outside this range, so apply would fail on it. */
const FONT_SIZE_RANGE = { min: 12, max: 64 };

function checkFontSizes(lmx, source, report) {
  for (const match of lmx.matchAll(/\bfontSize="([^"]*)"/g)) {
    const size = Number(match[1]);
    if (!Number.isFinite(size) || size < FONT_SIZE_RANGE.min || size > FONT_SIZE_RANGE.max) {
      report(`${source}: fontSize="${match[1]}" must be between ${FONT_SIZE_RANGE.min} and ${FONT_SIZE_RANGE.max}`);
    }
  }
}

const DAYS_PER_UNIT = { m: 1 / 1440, h: 1 / 24, d: 1 };

/** The day after joining the list on which a workflow sends: its initial wait, then its day. */
function sendDay(workflow) {
  return workflow.day + (workflow.initialWait ? workflow.initialWait.amount * DAYS_PER_UNIT[workflow.initialWait.unit] : 0);
}

function checkFeatureSpacing(workflows, report) {
  const features = workflows.filter((workflow) => workflow.feature).sort((a, b) => sendDay(a) - sendDay(b));
  const format = (workflow) => `'${workflow.key}' (day ${Math.round(sendDay(workflow) * 100) / 100})`;
  for (let index = 1; index < features.length; index += 1) {
    const [earlier, later] = [features[index - 1], features[index]];
    if (sendDay(later) - sendDay(earlier) < MINIMUM_DAYS_BETWEEN_FEATURE_EMAILS) {
      report(`feature emails ${format(earlier)} and ${format(later)} are less than ${MINIMUM_DAYS_BETWEEN_FEATURE_EMAILS} days apart`);
    }
  }
}

function checkNoStrayEmails(workflows, languages, root, report) {
  const declared = new Set(workflows.flatMap((workflow) => workflow.emails.map((email) => email.key)));
  for (const directory of listFiles(path.join(root, 'emails'))) {
    if (!declared.has(directory)) {
      report(`emails/${directory} is not used by any workflow`);
      continue;
    }
    for (const file of listFiles(path.join(root, 'emails', directory))) {
      if (!languages.all.some((language) => file === `${language}.lmx`)) {
        report(`emails/${directory}/${file} is not an email of a manifest language`);
      }
    }
  }
}

function requireText(value, where, report) {
  if (typeof value !== 'string' || value.trim() === '') {
    report(`${where} must be a non-empty string`);
    return '';
  }
  return value;
}

function readOptional(file) {
  return existsSync(file) ? readFileSync(file, 'utf8') : null;
}

function listFiles(directory) {
  return existsSync(directory) ? readdirSync(directory).filter((name) => !name.startsWith('.')).sort() : [];
}
