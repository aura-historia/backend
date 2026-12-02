// The apply record: what the last apply wrote, kept in Loops next to the objects it describes.
//
// Loops compiles LMX and serializes it again, so the copy it returns is not the text the repo sent
// and cannot be compared with it. Instead, apply records the revision ID Loops returned for each
// object it wrote, with a hash of the repo content it wrote there. A later run then tells a repo
// change (same revision, different hash) from an edit in the Loops UI (different revision).
//
// The workflow group's description holds the footers' record. Each workflow's description holds
// that workflow's record, which Loops caps at 255 characters, so it stores fixed-width marks
// instead of IDs and full hashes: its length depends only on the workflow key and email count, and
// the manifest is validated against the cap before anything talks to Loops.

import { createHash } from 'node:crypto';

const MARKER = 'aura-loops-record:';
// Version 1 uses long field names: the group's record, and workflow records written before a
// workflow's record had to fit the description limit. Version 2 is the compact workflow record.
const LONG_RECORD = 1;
const WORKFLOW_RECORD = 2;

/** Length limits Loops enforces on what apply writes. */
export const LOOPS_LIMITS = Object.freeze({
  // Not in the OpenAPI spec; Loops answers a longer one with 400 "String must contain at most 255 character(s)".
  workflowDescription: 255,
  segmentName: 255,
  segmentDescription: 1000,
});

export const MANAGED_NOTICE =
  'Managed from the aura-historia/backend repository (loops/). Change it there: edits made in Loops are reported, not overwritten.';

/** A mark is 24 bits of a SHA-256 in base64url: four characters. */
const MARK_LENGTH = 4;
const EMAIL_MARKS_LENGTH = 2 * MARK_LENGTH;
/** Stands for an email node without a record; never appears in base64url. */
const NO_EMAIL_RECORD = '.'.repeat(EMAIL_MARKS_LENGTH);

/** JSON with sorted object keys, so equal values always serialize, and hash, the same way. */
export function canonicalJson(value) {
  if (Array.isArray(value)) return `[${value.map(canonicalJson).join(',')}]`;
  if (value && typeof value === 'object') {
    return `{${Object.keys(value)
      .filter((key) => value[key] !== undefined)
      .sort()
      .map((key) => `${JSON.stringify(key)}:${canonicalJson(value[key])}`)
      .join(',')}}`;
  }
  return JSON.stringify(value);
}

export function contentHash(value) {
  return createHash('sha256').update(canonicalJson(value)).digest('hex').slice(0, 16);
}

function mark(value) {
  return createHash('sha256').update(value).digest('base64url').slice(0, MARK_LENGTH);
}

/** The mark of an email's revision; it names the email, so a mark cannot match another email. */
export function revisionMark(emailMessageId, contentRevisionId) {
  return mark(`${emailMessageId}:${contentRevisionId}`);
}

/** The mark of the repo content apply wrote to an email. */
export function contentMark(hash) {
  return mark(hash);
}

/** An email's record entry: the marks of the revision Loops returned and of the content apply wrote. */
export function emailRecord(emailMessageId, contentRevisionId, hash) {
  return [revisionMark(emailMessageId, contentRevisionId), contentMark(hash)];
}

/** A description that names its manager, with free text before it: segments carry no record. */
export function managedDescription(text) {
  return [text, MANAGED_NOTICE].filter(Boolean).join('\n\n');
}

/** The workflow group's description: the notice and the footers' record. */
export function describeGroupRecord(record) {
  return `${MANAGED_NOTICE}\n\n${MARKER}${JSON.stringify({ v: LONG_RECORD, ...record })}`;
}

export class RecordTooLong extends Error {}

/**
 * A workflow's description: its record alone, as the notice would not fit next to it. The group
 * the workflow sits in carries the notice.
 *
 * @param {{key: string, graph: string|null, emails: (string[]|null)[]}} record `emails` holds the
 *   record entry of each email node in graph order, or null for a node without one
 */
export function describeWorkflowRecord({ key, graph, emails }) {
  const description = serializeWorkflowRecord(key, graph, emails);
  if (description.length > LOOPS_LIMITS.workflowDescription) {
    throw new RecordTooLong(
      `the record of workflow '${key}' takes ${description.length} characters, more than the ` +
        `${LOOPS_LIMITS.workflowDescription} a Loops description holds; split the workflow`,
    );
  }
  return description;
}

/**
 * The longest record a workflow with this key and number of emails can have: every field is fixed
 * width, and the key, being kebab-case, needs no escaping.
 */
export function workflowRecordLength(key, emailCount) {
  return serializeWorkflowRecord(key, contentHash(null), new Array(emailCount).fill(null)).length;
}

function serializeWorkflowRecord(key, graph, emails) {
  const marks = emails.map((entry) => (entry ? entry.join('') : NO_EMAIL_RECORD)).join('');
  return `${MARKER}${JSON.stringify({ v: WORKFLOW_RECORD, k: key, g: graph, e: marks })}`;
}

/**
 * Reads the record from a description. Returns null when there is none, and throws when a
 * record is present but unreadable: a damaged record must not pass as "nothing applied yet".
 */
export function readRecord(description) {
  const line = (description ?? '').split('\n').find((candidate) => candidate.startsWith(MARKER));
  if (line === undefined) return null;
  let record;
  try {
    record = JSON.parse(line.slice(MARKER.length));
  } catch {
    throw new Error('the apply record in the Loops description is not valid JSON');
  }
  if (record?.v !== LONG_RECORD && record?.v !== WORKFLOW_RECORD) {
    throw new Error(`the apply record has unsupported version ${record?.v}`);
  }
  return record;
}

/**
 * The key and graph hash of a workflow record. Version 1 records, written before the record had
 * to fit the description limit, use long field names.
 */
export function workflowRecordFields(record) {
  if (!record) return null;
  return record.v === LONG_RECORD ? { key: record.key, graph: record.graph } : { key: record.k, graph: record.g };
}

/**
 * The email record entries of a workflow by email message ID. `emailIds` lists the live email
 * nodes in graph order, which the entries follow. Entries that do not line up with the graph,
 * because it changed since the record, count as none: the emails then show as edited in Loops.
 */
export function recordedEmails(record, emailIds) {
  if (!record) return new Map();
  if (record.v === LONG_RECORD) {
    return new Map(Object.entries(record.emails ?? {}).map(([id, [revision, hash]]) => [id, emailRecord(id, revision, hash)]));
  }
  const marks = typeof record.e === 'string' ? record.e : '';
  if (marks.length !== emailIds.length * EMAIL_MARKS_LENGTH) return new Map();
  const entries = new Map();
  emailIds.forEach((id, index) => {
    const entry = marks.slice(index * EMAIL_MARKS_LENGTH, (index + 1) * EMAIL_MARKS_LENGTH);
    if (entry !== NO_EMAIL_RECORD) entries.set(id, [entry.slice(0, MARK_LENGTH), entry.slice(MARK_LENGTH)]);
  });
  return entries;
}
