// An in-memory stand-in for the Loops endpoints the tool uses, following the OpenAPI contract:
// revision checks (409), no node or email edits while a workflow is sending (400), LMX that comes
// back re-serialized, add-to-list triggers that follow the workflow's mailing list, and exit nodes
// at the end of every path. Where the contract is silent it takes the less convenient answer:
// email edits also move the workflow revision.

export const NEWSLETTER_LIST_ID = 'list-newsletter';

export class FakeLoops {
  constructor() {
    this.sequence = 0;
    this.lists = [{ id: NEWSLETTER_LIST_ID, name: 'Newsletter', description: null, isPublic: false }];
    this.properties = [{ key: 'auraUserId', label: 'Aura user ID', type: 'string' }];
    this.groups = new Map();
    this.footers = new Map();
    this.workflows = new Map();
    this.messages = new Map();
    this.segments = new Map();
    this.campaigns = new Map();
    this.previews = [];
    this.writes = [];
  }

  /** IDs as long as Loops' 25-character ones, so records that hold them meet the real limits. */
  id(prefix) {
    this.sequence += 1;
    return `${prefix}-${String(this.sequence).padStart(24 - prefix.length, '0')}`;
  }

  revision() {
    return this.id('rev');
  }

  get(path, query) {
    return this.request('GET', path, { query });
  }

  post(path, body) {
    return this.request('POST', path, { body });
  }

  delete(path, body) {
    return this.request('DELETE', path, { body });
  }

  async request(method, path, { query = {}, body = {} } = {}) {
    if (method !== 'GET') this.writes.push(`${method} ${path}`);
    const route = ROUTES.find(([routeMethod, pattern]) => routeMethod === method && pattern.test(path));
    if (!route) throw new FakeError(404, `no fake route for ${method} ${path}`);
    const params = path.match(route[1]).slice(1);
    return structuredClone(route[2].call(this, { params, query, body: body ?? {} }));
  }

  // --- helpers for tests: what a person does in the Loops UI ---

  startWorkflow(workflowId) {
    this.workflows.get(workflowId).status = 'Sending';
  }

  editEmailInUi(messageId, lmx) {
    const message = this.messages.get(messageId);
    message.lmx = compile(lmx);
    message.contentRevisionId = this.revision();
  }

  editFooterInUi(footerId, lmx) {
    const variant = this.footers.get(footerId).variants[0];
    variant.draftLmx = compile(lmx);
    variant.publishedLmx = variant.draftLmx;
    variant.contentRevisionId = this.revision();
  }

  editWorkflowInUi(workflowId, fields) {
    const workflow = this.workflows.get(workflowId);
    Object.assign(workflow, fields);
    workflow.workflowRevisionId = this.revision();
  }

  editFooterPlacementInUi(footerId, placement) {
    this.footers.get(footerId).placement = placement;
  }

  editNodeInUi(workflowId, nodeId, fields) {
    const workflow = this.workflows.get(workflowId);
    Object.assign(workflow.nodes.get(nodeId), fields);
    workflow.workflowRevisionId = this.revision();
  }

  addCampaign(fields) {
    const id = this.id('campaign');
    const campaign = {
      id,
      url: `https://app.loops.so/campaigns/${id}`,
      status: 'Draft',
      mailingListId: NEWSLETTER_LIST_ID,
      audienceSegmentId: null,
      audienceFilter: null,
      ...fields,
    };
    this.campaigns.set(id, campaign);
    return campaign;
  }

  segmentByName(name) {
    return [...this.segments.values()].find((segment) => segment.name === name);
  }

  workflowByName(name) {
    return [...this.workflows.values()].find((workflow) => workflow.name === name);
  }

  // --- workflows ---

  view(workflow) {
    const nodes = {};
    for (const node of workflow.nodes.values()) nodes[node.id] = this.simplified(workflow, node);
    const { nodes: _nodes, createdAt: _createdAt, ...fields } = workflow;
    return { ...fields, nodes };
  }

  simplified(workflow, node) {
    const base = { typeName: node.typeName, nextNodeIds: [...node.nextNodeIds] };
    switch (node.typeName) {
      case 'AddToListTrigger':
        return { ...base, mailingListId: workflow.mailingListId, reEligible: node.reEligible };
      case 'ContactPropertyTrigger':
        return { ...base, contactPropertyQuery: node.contactPropertyQuery ?? null, reEligible: node.reEligible ?? false };
      case 'TimerAction':
        return { ...base, amount: node.amount, unit: node.unit };
      case 'SendEmailAction':
        return { ...base, emailMessageId: node.emailMessageId, subject: this.messages.get(node.emailMessageId).subject };
      default:
        return base;
    }
  }

  detail(workflow, node) {
    const simplified = this.simplified(workflow, node);
    if (node.typeName !== 'AudienceFilter') return { id: node.id, workflowId: workflow.id, ...simplified };
    return {
      id: node.id,
      workflowId: workflow.id,
      ...simplified,
      audienceFilter: node.audienceFilter,
      ...(node.audienceSegmentId ? { audienceSegmentId: node.audienceSegmentId } : {}),
      appliesDownstream: node.appliesDownstream,
    };
  }

  workflowFor(id, body, { editsGraph = true } = {}) {
    const workflow = this.workflows.get(id);
    if (!workflow) throw new FakeError(404, 'Workflow not found');
    if (body.expectedRevisionId !== workflow.workflowRevisionId) throw new FakeError(409, 'stale expectedRevisionId');
    if (editsGraph && workflow.status === 'Sending') throw new FakeError(400, 'workflow is sending');
    return workflow;
  }

  touch(workflow) {
    workflow.workflowRevisionId = this.revision();
  }

  newNode(workflow, typeName, fields = {}) {
    const node = { id: this.id('node'), typeName, nextNodeIds: [], ...fields };
    workflow.nodes.set(node.id, node);
    return node;
  }

  newNodeOfType(workflow, typeName) {
    switch (typeName) {
      case 'TimerAction':
        return this.newNode(workflow, typeName, { amount: 1, unit: 'd' });
      case 'AudienceFilter':
        return this.newNode(workflow, typeName, { audienceFilter: null, audienceSegmentId: null, appliesDownstream: true });
      case 'SendEmailAction':
        return this.newNode(workflow, typeName, { emailMessageId: this.newMessage(workflow.id).id });
      default:
        return this.newNode(workflow, typeName);
    }
  }

  newMessage(workflowId) {
    const message = {
      id: this.id('message'),
      workflowId,
      subject: '',
      previewText: '',
      fromName: '',
      fromEmail: '',
      replyToEmail: '',
      emailFormat: 'styled',
      lmx: '',
      footerId: null,
      contentRevisionId: this.revision(),
      updatedAt: new Date(0).toISOString(),
    };
    this.messages.set(message.id, message);
    return message;
  }

  deleteSubtree(workflow, nodeId) {
    const node = workflow.nodes.get(nodeId);
    for (const child of node.nextNodeIds) this.deleteSubtree(workflow, child);
    workflow.nodes.delete(nodeId);
  }
}

class FakeError extends Error {
  constructor(status, message) {
    super(`fake Loops ${status}: ${message}`);
    this.status = status;
  }
}

/**
 * Loops' length limits: segment names and descriptions per the OpenAPI spec, workflow descriptions
 * as Loops answered in production (the spec does not state it).
 */
function requireMaxLength(value, maximum) {
  if (typeof value === 'string' && value.length > maximum) {
    throw new FakeError(400, `String must contain at most ${maximum} character(s)`);
  }
}

/** Loops compiles LMX and serializes it again; the fake changes whitespace the same way. */
function compile(lmx) {
  return lmx.replace(/>\s+</g, '><').replace(/\s+/g, ' ').trim();
}

function page(items) {
  return {
    pagination: { totalResults: items.length, returnedResults: items.length, perPage: 50, totalPages: 1, nextCursor: null, nextPage: null },
    data: items,
  };
}

const ROUTES = [
  ['GET', /^\/v1\/lists$/, function () {
    return this.lists;
  }],
  ['GET', /^\/v1\/contacts\/properties$/, function () {
    return this.properties;
  }],
  ['POST', /^\/v1\/contacts\/properties$/, function ({ body }) {
    if (this.properties.some((property) => property.key === body.name)) throw new FakeError(400, 'property exists');
    this.properties.push({ key: body.name, label: body.name, type: body.type });
    return { success: true };
  }],
  ['GET', /^\/v1\/audience-segments$/, function () {
    return page([...this.segments.values()]);
  }],
  ['POST', /^\/v1\/audience-segments$/, function ({ body }) {
    requireMaxLength(body.name, 255);
    requireMaxLength(body.description, 1000);
    if (this.segmentByName(body.name)) throw new FakeError(400, 'a segment with this name exists');
    for (const condition of body.filter.conditions) {
      if (condition.type === 'activity' && !this.workflows.has(condition.id)) throw new FakeError(404, 'workflow not found');
    }
    const now = new Date(0).toISOString();
    const segment = { id: this.id('segment'), name: body.name, description: body.description ?? null, createdAt: now, updatedAt: now, filter: body.filter };
    this.segments.set(segment.id, segment);
    return segment;
  }],
  ['GET', /^\/v1\/campaigns$/, function () {
    return page([...this.campaigns.values()]);
  }],
  ['GET', /^\/v1\/workflow-groups$/, function () {
    return page([...this.groups.values()]);
  }],
  ['POST', /^\/v1\/workflow-groups$/, function ({ body }) {
    const group = { id: this.id('group'), name: body.name, description: body.description ?? '' };
    this.groups.set(group.id, group);
    return group;
  }],
  ['POST', /^\/v1\/workflow-groups\/([^/]+)$/, function ({ params: [id], body }) {
    return Object.assign(this.groups.get(id), body);
  }],
  ['GET', /^\/v1\/footers$/, function () {
    return page([...this.footers.values()].map(({ variants: _variants, ...footer }) => footer));
  }],
  ['POST', /^\/v1\/footers$/, function ({ body }) {
    const id = this.id('footer');
    const draft = compile('<Paragraph>{system.company_name} {system.company_address} <Link href="{system.unsubscribe_link}">Unsubscribe</Link></Paragraph>');
    const footer = {
      id,
      name: body.name,
      isDefault: false,
      placement: 'below',
      variants: [{ id: this.id('variant'), footerId: id, contentRevisionId: this.revision(), draftLmx: draft, publishedLmx: null, publishedAt: null }],
    };
    this.footers.set(id, footer);
    return footer;
  }],
  ['GET', /^\/v1\/footers\/([^/]+)$/, function ({ params: [id] }) {
    return this.footers.get(id);
  }],
  ['POST', /^\/v1\/footers\/([^/]+)$/, function ({ params: [id], body }) {
    return Object.assign(this.footers.get(id), body);
  }],
  ['POST', /^\/v1\/footers\/([^/]+)\/variants\/([^/]+)$/, function ({ params: [id], body }) {
    const variant = this.footers.get(id).variants[0];
    if (body.expectedRevisionId !== variant.contentRevisionId) throw new FakeError(409, 'stale expectedRevisionId');
    variant.draftLmx = compile(body.lmx);
    variant.contentRevisionId = this.revision();
    return variant;
  }],
  ['POST', /^\/v1\/footers\/([^/]+)\/variants\/([^/]+)\/publish$/, function ({ params: [id], body }) {
    const variant = this.footers.get(id).variants[0];
    if (body.expectedRevisionId !== variant.contentRevisionId) throw new FakeError(409, 'stale expectedRevisionId');
    variant.publishedLmx = variant.draftLmx;
    variant.publishedAt = new Date(0).toISOString();
    variant.contentRevisionId = this.revision();
    return variant;
  }],
  ['GET', /^\/v1\/workflows$/, function ({ query }) {
    return page(
      [...this.workflows.values()]
        .filter((workflow) => !query.workflowGroupId || workflow.workflowGroupId === query.workflowGroupId)
        .map(({ id, url, name, workflowGroupId }) => ({ id, url, name, workflowGroupId })),
    );
  }],
  ['POST', /^\/v1\/workflows$/, function ({ body }) {
    requireMaxLength(body.description, 255);
    const id = this.id('workflow');
    const workflow = {
      id,
      url: `https://app.loops.so/workflows/${id}`,
      name: body.name,
      description: body.description ?? '',
      workflowGroupId: body.workflowGroupId,
      mailingListId: body.mailingListId ?? null,
      status: 'Draft',
      workflowRevisionId: this.revision(),
      nodes: new Map(),
    };
    const exit = this.newNode(workflow, 'ExitAction');
    workflow.rootNodeId = this.newNode(workflow, 'BlankTrigger', { nextNodeIds: [exit.id] }).id;
    this.workflows.set(id, workflow);
    return this.view(workflow);
  }],
  ['GET', /^\/v1\/workflows\/([^/]+)$/, function ({ params: [id] }) {
    return this.view(this.workflows.get(id));
  }],
  ['POST', /^\/v1\/workflows\/([^/]+)$/, function ({ params: [id], body }) {
    requireMaxLength(body.description, 255);
    const workflow = this.workflowFor(id, body, { editsGraph: false });
    const { expectedRevisionId: _revision, ...fields } = body;
    Object.assign(workflow, fields);
    this.touch(workflow);
    return this.view(workflow);
  }],
  ['POST', /^\/v1\/workflows\/([^/]+)\/mailing-list$/, function ({ params: [id], body }) {
    const workflow = this.workflowFor(id, body);
    workflow.mailingListId = body.mailingListId;
    this.touch(workflow);
    return { status: 'updated', mailingListId: body.mailingListId, workflowRevisionId: workflow.workflowRevisionId, queuedContactCount: 0, workflow: this.view(workflow) };
  }],
  ['POST', /^\/v1\/workflows\/([^/]+)\/nodes$/, function ({ params: [id], body }) {
    const workflow = this.workflowFor(id, body);
    if (body.insertMode !== 'after') throw new FakeError(400, 'the fake supports insertMode after only');
    const from = workflow.nodes.get(body.fromNodeId);
    if (from.nextNodeIds.length !== 1 || from.typeName === 'ExitAction') throw new FakeError(400, 'fromNodeId needs exactly one outgoing node');
    const node = this.newNodeOfType(workflow, body.nodeTypeName);
    const createdChildNodes = [];
    if (body.nodeTypeName === 'BranchNode') {
      workflow.nodes.delete(from.nextNodeIds[0]);
      for (let index = 0; index < 2; index += 1) {
        const child = this.newNodeOfType(workflow, 'AudienceFilter');
        child.nextNodeIds = [this.newNode(workflow, 'ExitAction').id];
        node.nextNodeIds.push(child.id);
        createdChildNodes.push(this.detail(workflow, child));
      }
    } else {
      node.nextNodeIds = [from.nextNodeIds[0]];
    }
    from.nextNodeIds = [node.id];
    this.touch(workflow);
    return { node: { ...this.detail(workflow, node), workflowRevisionId: workflow.workflowRevisionId }, createdChildNodes, workflow: this.view(workflow) };
  }],
  ['POST', /^\/v1\/workflows\/([^/]+)\/nodes\/([^/]+)\/add-branch$/, function ({ params: [id, nodeId], body }) {
    const workflow = this.workflowFor(id, body);
    const branch = workflow.nodes.get(nodeId);
    const child = this.newNodeOfType(workflow, 'AudienceFilter');
    child.nextNodeIds = [this.newNode(workflow, 'ExitAction').id];
    branch.nextNodeIds.push(child.id);
    this.touch(workflow);
    return { node: this.detail(workflow, child), workflow: this.view(workflow) };
  }],
  ['GET', /^\/v1\/workflows\/([^/]+)\/nodes\/([^/]+)$/, function ({ params: [id, nodeId] }) {
    const workflow = this.workflows.get(id);
    return this.detail(workflow, workflow.nodes.get(nodeId));
  }],
  ['POST', /^\/v1\/workflows\/([^/]+)\/nodes\/([^/]+)$/, function ({ params: [id, nodeId], body }) {
    const workflow = this.workflowFor(id, body);
    const node = workflow.nodes.get(nodeId);
    const { typeName, ...fields } = body.payload;
    if (fields.audienceSegmentId && !this.segments.has(fields.audienceSegmentId)) throw new FakeError(404, 'audience segment not found');
    for (const condition of fields.audienceFilter?.conditions ?? []) {
      if (condition.type === 'activity' && !this.workflows.has(condition.id)) throw new FakeError(404, 'workflow not found');
    }
    if (typeName) {
      if (!node.typeName.endsWith('Trigger')) throw new FakeError(400, 'only triggers change type');
      node.typeName = typeName;
    }
    Object.assign(node, fields);
    this.touch(workflow);
    return { ...this.detail(workflow, node), workflowRevisionId: workflow.workflowRevisionId, workflow: this.view(workflow) };
  }],
  ['DELETE', /^\/v1\/workflows\/([^/]+)\/nodes\/([^/]+)\/recursive$/, function ({ params: [id, nodeId], body }) {
    const workflow = this.workflowFor(id, body);
    const parent = [...workflow.nodes.values()].find((node) => node.nextNodeIds.includes(nodeId));
    this.deleteSubtree(workflow, nodeId);
    parent.nextNodeIds = parent.nextNodeIds.filter((child) => child !== nodeId);
    if (parent.nextNodeIds.length === 0 && parent.typeName !== 'BranchNode') {
      parent.nextNodeIds = [this.newNode(workflow, 'ExitAction').id];
    }
    this.touch(workflow);
    return { status: 'deleted', nodeIds: [nodeId], workflowRevisionId: workflow.workflowRevisionId, queuedContactCount: 0, workflow: this.view(workflow) };
  }],
  ['GET', /^\/v1\/email-messages\/([^/]+)$/, function ({ params: [id] }) {
    const { workflowId: _workflowId, ...message } = this.messages.get(id);
    return message;
  }],
  ['POST', /^\/v1\/email-messages\/([^/]+)$/, function ({ params: [id], body }) {
    const message = this.messages.get(id);
    if (this.workflows.get(message.workflowId).status === 'Sending') throw new FakeError(400, 'workflow is sending');
    if (body.expectedRevisionId !== message.contentRevisionId) throw new FakeError(409, 'stale expectedRevisionId');
    const { expectedRevisionId: _revision, contactPropertiesFallbacks, lmx, ...fields } = body;
    Object.assign(message, fields);
    if (lmx !== undefined) message.lmx = compile(lmx);
    const fallbacks = { ...(message.contactPropertiesFallbacks ?? {}) };
    for (const [key, value] of Object.entries(contactPropertiesFallbacks ?? {})) {
      if (value === null) delete fallbacks[key];
      else fallbacks[key] = value;
    }
    message.contactPropertiesFallbacks = fallbacks;
    message.contentRevisionId = this.revision();
    this.touch(this.workflows.get(message.workflowId));
    const { workflowId: _workflowId, ...result } = message;
    return result;
  }],
  ['GET', /^\/v1\/email-messages\/([^/]+)\/guardian$/, function ({ params: [id] }) {
    const message = this.messages.get(id);
    const missing = message.lmx.includes('{contact.firstName}') && !message.contactPropertiesFallbacks?.firstName;
    return {
      errors: [],
      warnings: missing
        ? [{ rule: 'missingFallbackContactProperties', title: 'Missing fallback', description: '', items: [{ label: 'First name', codeName: 'firstName' }] }]
        : [],
    };
  }],
  ['POST', /^\/v1\/email-messages\/([^/]+)\/render$/, function ({ params: [id] }) {
    return { html: `<html><title>${this.messages.get(id).subject}</title>${this.messages.get(id).lmx}</html>` };
  }],
  ['POST', /^\/v1\/email-messages\/([^/]+)\/preview$/, function ({ params: [id], body }) {
    this.previews.push({ messageId: id, ...body });
    return { success: true };
  }],
];
