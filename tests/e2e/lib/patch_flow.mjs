/**
 * Mock model steps for the `patch` tool.
 *
 * Since Dec 1 one `patch` tool replaces `edit_file`, `patch_files` and `preview_patch`, and the
 * agent enforces the order a model must follow:
 * 1. read every existing file it will update or delete with `read_file`;
 * 2. preview with `patch` and `dry_run: true`, which writes nothing and returns a review ID;
 * 3. apply with `patch`, `dry_run: false` and that review ID (the edits may be left out).
 * Each helper returns one scripted reply for startMockAnthropicServer; a reply is one request.
 */

const REVIEW_ID_LINE = /Review ID: ([0-9a-f]{64})\b/;

function toolResultText(block) {
  if (typeof block.content === 'string') return block.content;
  if (Array.isArray(block.content)) {
    return block.content.map((part) => (typeof part === 'string' ? part : part?.text || '')).join('\n');
  }
  return '';
}

/** The review ID in the result of tool call `toolUseId`, as the mock provider received it. */
export function reviewIdFrom(reqCtx, toolUseId) {
  for (const msg of reqCtx.body?.messages || []) {
    if (msg?.role !== 'user' || !Array.isArray(msg.content)) continue;
    for (const block of msg.content) {
      if (block?.type !== 'tool_result' || block.tool_use_id !== toolUseId) continue;
      const match = toolResultText(block).match(REVIEW_ID_LINE);
      if (match) return match[1];
      throw new Error(`No review ID in the result of ${toolUseId}: ${toolResultText(block)}`);
    }
  }
  throw new Error(`No result for ${toolUseId} in the request`);
}

/** One reply that reads each path, in one batch. Call ids are `${id}_read0`, `${id}_read1`, ... */
export function readStep(id, paths) {
  return {
    toolCalls: paths.map((p, i) => ({ id: `${id}_read${i}`, name: 'read_file', input: { path: p } })),
  };
}

/** One reply that previews `edits`. The call id is `${id}_preview`. */
export function previewStep(id, edits) {
  return {
    toolCalls: [{ id: `${id}_preview`, name: 'patch', input: { dry_run: true, edits } }],
  };
}

/**
 * One reply that applies the preview made by `previewStep(id, ...)`. The call id is `${id}_apply`.
 * Pass `edits` to send them again with the review ID; leave them out to reuse the reviewed ones.
 */
export function applyStep(id, { edits } = {}) {
  return (reqCtx) => ({
    toolCalls: [
      {
        id: `${id}_apply`,
        name: 'patch',
        input: {
          dry_run: false,
          review_id: reviewIdFrom(reqCtx, `${id}_preview`),
          ...(edits ? { edits } : {}),
        },
      },
    ],
  });
}

/** Read (when `reads` is not empty), preview, then apply: the replies for one whole patch. */
export function patchSteps(id, { reads = [], edits, resendEdits = false }) {
  return [
    ...(reads.length > 0 ? [readStep(id, reads)] : []),
    previewStep(id, edits),
    applyStep(id, resendEdits ? { edits } : {}),
  ];
}
