// The apply record: what the last apply wrote, kept in Loops next to the objects it describes.
//
// Loops compiles LMX and serializes it again, so the copy it returns is not the text the repo sent
// and cannot be compared with it. Instead, apply records the revision ID Loops returned for each
// object it wrote, with a hash of the repo content it wrote there. A later run then tells a repo
// change (same revision, different hash) from an edit in the Loops UI (different revision).

import { createHash } from 'node:crypto';

const MARKER = 'aura-loops-record:';
const RECORD_VERSION = 1;

export const MANAGED_NOTICE =
  'Managed from the aura-historia/backend repository (loops/). Change it there: edits made in Loops are reported, not overwritten.';

/** A description that names its manager, with free text before it: segments carry no record. */
export function managedDescription(text) {
  return [text, MANAGED_NOTICE].filter(Boolean).join('\n\n');
}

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

/** Writes a record into a description, after the managed notice. */
export function describeWithRecord(record) {
  return `${MANAGED_NOTICE}\n\n${MARKER}${JSON.stringify({ v: RECORD_VERSION, ...record })}`;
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
  if (record?.v !== RECORD_VERSION) throw new Error(`the apply record has unsupported version ${record?.v}`);
  return record;
}
