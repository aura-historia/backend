#!/usr/bin/env node
// Entry point: `validate` checks the repo offline; `plan` compares it with Loops; `apply` writes it.
// See loops/README.md for the commands, the environment and what stays a step in the Loops UI.

import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

import { ApplyRefused, apply } from './apply.mjs';
import { hasChanges, inspect } from './inspect.mjs';
import { LoopsClient } from './loops-client.mjs';
import { ManifestError, loadManifest } from './manifest.mjs';
import { formatPlan, guardianFindings, managedEmails, renderEmails } from './report.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const USAGE = `usage: node src/cli.mjs <validate | plan [--html <dir>] | apply [--overwrite <target>]...>

Environment for plan and apply:
  LOOPS_API_KEY              Loops API key (never printed)
  LOOPS_NEWSLETTER_LIST_ID   the newsletter list every workflow targets
  LOOPS_API_BASE_URL         optional, defaults to https://app.loops.so/api
  LOOPS_PREVIEW_RECIPIENTS   apply only: comma-separated addresses that get previews`;

async function main(argv, env) {
  const { positionals, values } = parseArgs({
    args: argv,
    allowPositionals: true,
    options: { html: { type: 'string' }, overwrite: { type: 'string', multiple: true }, help: { type: 'boolean' } },
  });
  const [command] = positionals;
  if (values.help || !['validate', 'plan', 'apply'].includes(command) || positionals.length !== 1) {
    console.log(USAGE);
    return values.help ? 0 : 2;
  }

  const desired = loadManifest(ROOT);
  const emailCount = desired.workflows.reduce((count, workflow) => count + workflow.emails.length, 0);
  console.log(
    `manifest is valid: ${desired.properties.length} properties, ${desired.languages.length} languages, ` +
      `${desired.workflows.length} workflows, ${emailCount} emails, ${desired.segments.length} segments`,
  );
  if (command === 'validate') return 0;

  const mailingListId = requireEnv(env, 'LOOPS_NEWSLETTER_LIST_ID');
  const loops = new LoopsClient({ apiKey: requireEnv(env, 'LOOPS_API_KEY'), baseUrl: env.LOOPS_API_BASE_URL || undefined });
  const options = { mailingListId, overwrite: new Set(values.overwrite ?? []) };
  const state = await inspect(loops, desired, options);
  console.log(formatPlan(state));
  return command === 'plan'
    ? runPlan(loops, desired, state, values.html)
    : runApply(loops, desired, state, options, parseRecipients(env.LOOPS_PREVIEW_RECIPIENTS));
}

async function runPlan(loops, desired, state, htmlDir) {
  const emails = managedEmails(state);
  const findings = await guardianFindings(loops, emails);
  printFindings(findings);
  if (htmlDir) {
    await renderEmails(loops, desired, emails, htmlDir);
    console.log(`rendered ${emails.length} email(s) to ${htmlDir}`);
  }
  return state.plan.blockers.length > 0 ? 1 : 0;
}

async function runApply(loops, desired, state, options, previewRecipients) {
  if (!hasChanges(state)) {
    console.log('nothing to apply');
    return state.plan.blockers.length > 0 ? 1 : 0;
  }
  const result = await apply(loops, desired, state, { ...options, previewRecipients, log: (line) => console.log(line) });
  console.log(result.previews);
  const findings = await guardianFindings(loops, result.written);
  printFindings(findings);

  const after = await inspect(loops, desired, options);
  if (after.plan.changes.length > 0 || after.plan.blockers.length > 0) {
    console.log(`after apply, the plan is not empty:\n${formatPlan(after)}`);
    return 1;
  }
  console.log('after apply, Loops matches the repo');
  return findings.some((finding) => finding.level === 'error') ? 1 : 0;
}

function printFindings(findings) {
  console.log('Guardian:');
  if (findings.length === 0) console.log('  no errors or warnings');
  for (const finding of findings) console.log(`  - ${finding.line}`);
}

function requireEnv(env, name) {
  const value = env[name]?.trim();
  if (!value) throw new Error(`${name} is not set`);
  return value;
}

function parseRecipients(value) {
  return (value ?? '')
    .split(',')
    .map((address) => address.trim())
    .filter(Boolean);
}

main(process.argv.slice(2), process.env).then(
  (code) => {
    process.exitCode = code;
  },
  (error) => {
    console.error(error instanceof ManifestError || error instanceof ApplyRefused ? error.message : `error: ${error.message}`);
    process.exitCode = 1;
  },
);
