// Parsing of the email and footer files: LMX bodies, email front matter and the variables they use.

const FRONT_MATTER_FENCE = '---';
const EMAIL_FIELDS = new Set(['subject', 'previewText']);
const FALLBACK_PREFIX = 'fallback.';

/**
 * Parses an email file: a front matter block with `subject`, `previewText` and optional
 * `fallback.<property>` lines, followed by the LMX body.
 *
 * @returns {{subject: string, previewText: string, fallbacks: Record<string, string>, lmx: string}}
 */
export function parseEmailFile(text, source) {
  const lines = text.replace(/\r\n/g, '\n').split('\n');
  if (lines[0] !== FRONT_MATTER_FENCE) {
    throw new Error(`${source}: must start with a '---' front matter block`);
  }
  const end = lines.indexOf(FRONT_MATTER_FENCE, 1);
  if (end < 0) {
    throw new Error(`${source}: the front matter block is not closed with '---'`);
  }
  const fields = {};
  const fallbacks = {};
  for (const line of lines.slice(1, end)) {
    if (line.trim() === '') continue;
    const separator = line.indexOf(':');
    if (separator < 0) {
      throw new Error(`${source}: front matter line '${line}' is not 'key: value'`);
    }
    const key = line.slice(0, separator).trim();
    const value = line.slice(separator + 1).trim();
    if (key.startsWith(FALLBACK_PREFIX)) {
      fallbacks[key.slice(FALLBACK_PREFIX.length)] = value;
    } else if (EMAIL_FIELDS.has(key)) {
      if (key in fields) throw new Error(`${source}: '${key}' is set twice`);
      fields[key] = value;
    } else {
      throw new Error(`${source}: unknown front matter key '${key}'`);
    }
  }
  for (const key of EMAIL_FIELDS) {
    if (!fields[key]) throw new Error(`${source}: '${key}' is missing or empty`);
  }
  const lmx = lines.slice(end + 1).join('\n').trim();
  if (lmx === '') throw new Error(`${source}: the LMX body is empty`);
  return { subject: fields.subject, previewText: fields.previewText, fallbacks, lmx };
}

/** Parses a footer file, which is LMX only. */
export function parseFooterFile(text, source) {
  const lmx = text.replace(/\r\n/g, '\n').trim();
  if (lmx === '') throw new Error(`${source}: the footer is empty`);
  return { lmx };
}

/**
 * Lists every `{...}` placeholder in a text as `{prefix, name}`; `prefix` is null for
 * unprefixed placeholders, which LMX rejects.
 */
export function placeholders(text) {
  const found = [];
  for (const match of text.matchAll(/\{([A-Za-z0-9_.:-]+)\}/g)) {
    const reference = match[1];
    const dot = reference.indexOf('.');
    found.push(
      dot < 0
        ? { prefix: null, name: reference, reference }
        : { prefix: reference.slice(0, dot), name: reference.slice(dot + 1), reference },
    );
  }
  return found;
}
