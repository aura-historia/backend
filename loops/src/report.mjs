// Formats the plan and reviews the managed emails Loops holds: Guardian content checks and,
// optionally, the rendered HTML of each email.

import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';

export function formatPlan({ plan }) {
  const lines = [];
  const section = (title, items, empty) => {
    lines.push(`${title}:`);
    if (items.length === 0) lines.push(`  ${empty}`);
    for (const item of items) lines.push(`  - ${item}`);
  };
  section('Changes', plan.changes, 'none: Loops matches the repo');
  section('Blockers', plan.blockers, 'none');
  section('Steps in the Loops UI', plan.notes, 'none');
  return lines.join('\n');
}

/** Emails that exist in Loops and that the plan keeps (a rebuild replaces its emails). */
export function managedEmails(state) {
  return state.workflows
    .filter((workflow) => workflow.graph !== 'rebuild')
    .flatMap((workflow) => workflow.emails.filter((email) => email.emailMessageId));
}

/** Runs Guardian on each email and lists its errors and warnings. */
export async function guardianFindings(loops, emails) {
  const findings = [];
  for (const email of emails) {
    const pending = email.status === 'update' ? ' (Loops copy; apply changes it)' : '';
    const report = await loops.get(`/v1/email-messages/${email.emailMessageId}/guardian`);
    for (const [level, issues] of [
      ['error', report.errors],
      ['warning', report.warnings],
    ]) {
      for (const issue of issues) {
        const items = issue.items.map((item) => item.codeName ?? item.label).join(', ');
        findings.push({ level, line: `${level}: ${email.target}${pending}: ${issue.title}${items ? ` (${items})` : ''}` });
      }
    }
  }
  return findings;
}

/**
 * Writes the rendered HTML of each email to `<htmlDir>/<email>/<language>.html`. Like Guardian,
 * it shows the copy in Loops: an email the plan changes shows its new content only after apply.
 */
export async function renderEmails(loops, desired, emails, htmlDir) {
  for (const email of emails) {
    const { html } = await loops.post(`/v1/email-messages/${email.emailMessageId}/render`, {
      contactProperties: { ...desired.previewContact, language: email.language },
    });
    const file = path.join(htmlDir, email.emailKey, `${email.language}.html`);
    mkdirSync(path.dirname(file), { recursive: true });
    writeFileSync(file, html);
  }
}
