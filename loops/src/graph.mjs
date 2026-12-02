// The workflow graph: the tree the manifest describes, the tree Loops holds, and how they differ.
//
// Every managed workflow has the same shape:
//
//   trigger: added to the workflow's mailing list (once per contact), or a change of a contact
//            property from one value to another (every time)
//   → optional initial wait → wait until the email's day
//   → language branch, one lane per language, the default language last as the catch-all
//   → per lane: the email behind its own audience filter, or a branch with one filter per variant
//
// Nodes are identified by their path in that tree (for example `lanes/de/audience`), so a live
// workflow can be matched to the manifest without storing Loops node IDs.
//
// Filters name other workflows and segments by manifest key. `ref` turns a key into its Loops ID,
// or into a pending placeholder while the object does not exist yet; apply resolves placeholders
// once it has created the objects.

import { canonicalJson, contentHash } from './record.mjs';

export const LANGUAGE_PROPERTY = 'language';
const PENDING = 'pending:';

/** The reference to an object apply has yet to create. */
export function pendingRef(kind, key) {
  return `${PENDING}${kind}:${key}`;
}

/** Turns a manifest key into the Loops ID of its workflow or segment, or a pending reference. */
export function loopsRef(workflowIds, segmentIds) {
  const ids = { workflow: workflowIds, segment: segmentIds };
  return (kind, key) => ids[kind]?.get(key) ?? pendingRef(kind, key);
}

/** Whether a value still holds a reference to an object apply has yet to create. */
export function hasPendingRef(value) {
  return canonicalJson(value).includes(`"${PENDING}`);
}

/** Replaces every pending reference in a value with the ID `ref` gives; fails when one is still missing. */
export function resolvePending(value, ref) {
  if (typeof value === 'string' && value.startsWith(PENDING)) {
    const [kind, key] = value.slice(PENDING.length).split(':');
    const id = ref(kind, key);
    if (id.startsWith(PENDING)) throw new Error(`the ${kind} '${key}' does not exist in Loops yet`);
    return id;
  }
  if (Array.isArray(value)) return value.map((item) => resolvePending(item, ref));
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, resolvePending(item, ref)]));
  }
  return value;
}

/** Builds the desired tree of one manifest workflow. */
export function desiredGraph(workflow, { languages, defaultLanguage, ref = pendingRef }) {
  const laneOrder = [...languages.filter((language) => language !== defaultLanguage), defaultLanguage];
  let next = node('lanes', 'BranchNode', {}, laneOrder.map((language) => lane(workflow, language, defaultLanguage, ref)));
  if (workflow.day > 0) next = node('day', 'TimerAction', { amount: workflow.day, unit: 'd' }, [next]);
  if (workflow.initialWait) next = node('wait', 'TimerAction', { ...workflow.initialWait }, [next]);
  return withPaths(triggerNode(workflow.trigger ?? { type: 'addedToList' }, [next]), '');
}

function triggerNode(trigger, children) {
  if (trigger.type === 'addedToList') return node('trigger', 'AddToListTrigger', { reEligible: false }, children);
  const contactPropertyQuery = {
    key: trigger.property,
    was: { operator: 'equal', value: trigger.from },
    is: { operator: 'equal', value: trigger.to },
  };
  return node('trigger', 'ContactPropertyTrigger', { contactPropertyQuery, reEligible: true }, children);
}

function lane(workflow, language, defaultLanguage, ref) {
  const languageFilter =
    language === defaultLanguage
      ? null
      : { match: 'all', conditions: [{ key: LANGUAGE_PROPERTY, operator: 'equals', value: language }] };
  const content =
    workflow.emails.length === 1
      ? guardedEmail('audience', workflow.emails[0], language, ref)
      : node(
          'variants',
          'BranchNode',
          {},
          workflow.emails.map((email) => filterNode(`variant-${email.key}`, email.audience, [emailNode(email, language)], ref)),
        );
  return filterNode(language, languageFilter, [content], ref);
}

function guardedEmail(name, email, language, ref) {
  return email.audience ? filterNode(name, email.audience, [emailNode(email, language)], ref) : emailNode(email, language);
}

function filterNode(name, audience, children, ref) {
  return node(name, 'AudienceFilter', filterConfig(audience, ref), children);
}

function emailNode(email, language) {
  return { ...node(`email-${email.key}`, 'SendEmailAction', {}, []), email: { emailKey: email.key, language } };
}

function node(name, type, config, children) {
  return { name, type, config, children };
}

function withPaths(tree, parentPath) {
  const nodePath = parentPath ? `${parentPath}/${tree.name}` : tree.name;
  return { ...tree, path: nodePath, children: tree.children.map((child) => withPaths(child, nodePath)) };
}

/** The node-update payload of an audience filter for a manifest audience (or none). */
export function filterConfig(audience, ref = pendingRef) {
  return {
    audienceFilter: audience ? apiFilter(audience, ref) : null,
    appliesDownstream: false,
    audienceSegmentId: audience?.segment ? ref('segment', audience.segment) : null,
  };
}

/** The Loops filter of a manifest audience, or null when it has no conditions of its own. */
export function apiFilter(audience, ref = pendingRef) {
  if (audience.conditions.length === 0) return null;
  return { match: audience.match, conditions: audience.conditions.map((condition) => apiCondition(condition, ref)) };
}

function apiCondition(condition, ref) {
  if (condition.activity !== undefined) {
    return { type: 'activity', action: condition.activity, negate: condition.negate, target: 'workflow', id: ref('workflow', condition.workflow) };
  }
  return {
    type: 'property',
    key: condition.key,
    operator: condition.operator,
    ...(condition.value === undefined ? {} : { value: condition.value }),
  };
}

/** Puts a filter into the comparable form: property values as strings, absent values as null. */
export function normalizeFilter(filter) {
  if (!filter) return null;
  return { match: filter.match, conditions: (filter.conditions ?? []).map(normalizeCondition) };
}

function normalizeCondition(condition) {
  switch (condition.type) {
    case 'property':
      return {
        type: 'property',
        key: condition.key,
        operator: condition.operator,
        value: condition.value === undefined || condition.value === null ? null : String(condition.value),
      };
    case 'activity':
      return { type: 'activity', action: condition.action, negate: condition.negate === true, target: condition.target, id: condition.id };
    default:
      return condition;
  }
}

function normalizeComparison(comparison) {
  return { operator: comparison?.operator ?? null, value: comparison?.value === undefined || comparison?.value === null ? null : String(comparison.value) };
}

function comparableConfig(type, config) {
  switch (type) {
    case 'AddToListTrigger':
      // The trigger's list is the workflow's mailing list, which is compared on the workflow.
      return { reEligible: config.reEligible };
    case 'ContactPropertyTrigger': {
      const query = config.contactPropertyQuery;
      return {
        contactPropertyQuery: query ? { key: query.key, was: normalizeComparison(query.was), is: normalizeComparison(query.is) } : null,
        reEligible: config.reEligible,
      };
    }
    case 'TimerAction':
      return { amount: Number(config.amount), unit: config.unit };
    case 'AudienceFilter':
      return {
        audienceFilter: normalizeFilter(config.audienceFilter),
        appliesDownstream: config.appliesDownstream,
        audienceSegmentId: config.audienceSegmentId ?? null,
      };
    case 'SendEmailAction':
      return config.emailMessageId === undefined ? {} : { emailMessageId: config.emailMessageId };
    default:
      return {};
  }
}

/**
 * Reads a workflow and the details of its audience filters into a tree. Exit nodes are leaves and
 * left out. A node reached twice (converging paths) is outside the managed shape and reported.
 */
export async function readLiveGraph(loops, workflowId) {
  const workflow = await loops.get(`/v1/workflows/${workflowId}`);
  const seen = new Set();
  const build = async (id, parentPath) => {
    const simplified = workflow.nodes[id];
    if (!simplified) throw new Error(`workflow ${workflowId} references the unknown node ${id}`);
    if (seen.has(id)) return { id, type: 'ConvergingPath', config: {}, children: [], path: parentPath };
    seen.add(id);
    const details =
      simplified.typeName === 'AudienceFilter' ? await loops.get(`/v1/workflows/${workflowId}/nodes/${id}`) : simplified;
    const children = [];
    for (const childId of simplified.nextNodeIds ?? []) {
      if (workflow.nodes[childId]?.typeName === 'ExitAction') continue;
      children.push(await build(childId, `${parentPath}/${children.length}`));
    }
    return { id, type: simplified.typeName, config: comparableConfig(simplified.typeName, details), children };
  };
  return { workflow, root: await build(workflow.rootNodeId, '') };
}

/**
 * A hash of what apply manages on a live workflow: its name, mailing list and the graph's types,
 * settings and email IDs, without node IDs.
 */
export function liveWorkflowHash(workflow, liveRoot) {
  const strip = (tree) => ({ type: tree.type, config: tree.config, children: tree.children.map(strip) });
  return contentHash({ name: workflow.name, mailingListId: workflow.mailingListId ?? null, graph: strip(liveRoot) });
}

/**
 * Matches the live tree against the desired tree.
 *
 * @returns {{mismatch: string|null, updates: object[], emails: object[]}} `mismatch` describes the
 * first place where the shape differs; `updates` lists nodes whose settings differ; `emails`
 * pairs every desired email with its live email message.
 */
export function compareGraphs(desired, live) {
  const result = { mismatch: null, updates: [], emails: [] };
  const walk = (want, have) => {
    if (result.mismatch) return;
    if (!have || want.type !== have.type || want.children.length !== have.children.length) {
      result.mismatch =
        `${want.path}: expected ${want.type} with ${want.children.length} next node(s), found ` +
        (have ? `${have.type} with ${have.children.length}` : 'nothing');
      return;
    }
    if (want.type === 'SendEmailAction') {
      result.emails.push({ path: want.path, ...want.email, nodeId: have.id, emailMessageId: have.config.emailMessageId });
    } else {
      const wanted = comparableConfig(want.type, want.config);
      if (canonicalJson(wanted) !== canonicalJson(have.config)) {
        result.updates.push({ path: want.path, nodeId: have.id, type: want.type, config: want.config });
      }
    }
    want.children.forEach((child, index) => walk(child, have.children[index]));
  };
  walk(desired, live);
  if (result.mismatch) {
    result.updates = [];
    result.emails = [];
  }
  return result;
}

/** Every desired node in build order (parents before children). */
export function flatten(tree) {
  return [tree, ...tree.children.flatMap(flatten)];
}

/** The email message IDs of a live tree's email nodes, in graph order: the order of the workflow record. */
export function emailMessageIds(liveRoot) {
  return flatten(liveRoot)
    .map((node) => node.config.emailMessageId)
    .filter(Boolean);
}
