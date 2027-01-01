/* Messages that the agent has not taken yet. A message leaves the box when it is sent and stands in the thread at once.
   Until the agent has taken it, it says what it waits for. One that the agent does not get goes back into the box of its
   chat, before what was typed since. None is ever sent again by itself.

   A message goes through three hands: the page sends it, the server notes it for all pages on the chat (`sent`), and the
   agent says that it took it (`user`).

   # Limits

   - A message is known by its text when the agent takes it. Of two that say the same the one sent first is taken first.
   - Its pictures do not come back into the box after the page was loaded again.
   - Only the page that sent a message has a box to put it back into. Elsewhere it stays in the thread as not used. */

/** What is known of a message on its way before the server tells what was said. It tells all of it again. */
const UNKNOWN = { isSent: false, sent: undefined, isStopped: false };

/** Said of a message when the page is not told what became of it. */
const CANNOT_TELL = "The connection dropped, and the page cannot tell whether it arrived. It is back in the box: check the chat before you send it again.";

const WAITS_FOR = { punch_in: "waits for the next step", line_up: "waits for the end of this turn" };

/** Whether the person sent `message` on this page, and it went out. */
const isOnItsWay = ({ isMine, out }) => isMine && out !== undefined;

/** A name for a message. `randomUUID` is missing on a page that came over plain HTTP from another computer. */
const newName = () => Array.from(crypto.getRandomValues(new Uint8Array(12)), (part) => part.toString(16).padStart(2, "0")).join("");

/** The first message that waits for something the agent does now. What is written next goes above it. */
function firstWaitingRow() {
  return waiting.find(({ row, startedTurn }) => !startedTurn && row?.isConnected)?.row ?? null;
}

/** Where what is written next goes. */
function endOfThread() {
  const end = typingIndicatorEl();
  const first = firstWaitingRow();
  return first && !(end?.compareDocumentPosition(first) & Node.DOCUMENT_POSITION_FOLLOWING) ? first : end;
}

/** Says of a message in the thread what it waits for. */
function tagWaiting({ row, delivery, startedTurn, isSent, out }) {
  const tag = row?.querySelector(".entry-tag");
  if (!tag) return;
  const isOut = isSent || out !== undefined;
  tag.textContent = !isOut ? "sending" : startedTurn ? "task" : (WAITS_FOR[delivery] ?? WAITS_FOR.line_up);
  row.classList.toggle("is-waiting", !startedTurn);
}

function makeRow(message) {
  const { text, images } = message.shown ?? { text: message.typed.trim(), images: message.images };
  message.row = createEntryElement("user", "You", "task", text, "", { attachments: images });
  tagWaiting(message);
  setActiveThreadTitle(text || message.typed || "Images");
}

/** Puts `message` in the thread. What starts a turn stands where it stays; what waits stands below what is written. */
function showWaiting(message) {
  makeRow(message);
  ui.timeline.insertBefore(message.row, message.startedTurn ? typingIndicatorEl() : null);
  entries += 1;
  if (entries > MAX_TIMELINE_ENTRIES) trimOldestEntry();
  scrollIfFollowing(timelineFollowing);
}

/** The person sends a message: `typed` and `images` are what the box had. */
function keepWaiting({ typed, images, delivery }) {
  const isNext = !active && !waiting.length;
  const startedTurn = isNext && !catchingUp;
  // Its agent is told that the person was in another chat meanwhile, with the first message of the next turn.
  const cameBack = isNext && at.wasLeft;
  if (cameBack) at.wasLeft = false;
  const message = { id: newName(), typed, images, delivery, startedTurn, firstSent, cameBack, isMine: true };
  waiting = [...waiting, message];
  timelineFollowing = true;
  showWaiting(message);
  return message;
}

/** Shows `message` as the server has it: without what looks like a secret, and with the pictures that the page does not
    have any more after it was loaded again. */
function showAsSent(message) {
  const { text, images } = chatImages.splitImageRefs(message.sent);
  message.shown = { text, images: message.images.length ? message.images : images };
  if (message.firstSent === false) activeThreadTitle = "";
  const { row } = message;
  if (!row) return;
  makeRow(message);
  row.replaceWith(message.row);
}

/** The server has a message, from this page or from another one. The agent gets it next. */
function noteSent({ id, text, delivery, input_line: inputLine }) {
  const known = waiting.find((message) => message.id === id);
  if (known) {
    Object.assign(known, { isSent: true, sent: text, inputLine });
    const lacksPictures = chatImages.splitImageRefs(text).images.length > known.images.length;
    if (known.isMine && (text !== known.out || lacksPictures)) showAsSent(known);
    if (known.row) tagWaiting(known);
    else showWaiting(known);
    return;
  }
  const startedTurn = !active && !waiting.length;
  const message = { id, typed: text, images: [], shown: chatImages.splitImageRefs(text), delivery, startedTurn, isSent: true, sent: text, inputLine };
  waiting = [...waiting, message];
  showWaiting(message);
}

function forgetWaiting(message) {
  waiting = waiting.filter((other) => other !== message);
  if (message.cameBack) at.wasLeft = true;
  if (!message.row?.isConnected) return;
  message.row.remove();
  entries -= 1;
}

/** Whether the agent, when it says `text`, took what went out as `sent`. What the files that it names say comes after it. */
const isMadeOf = (text, sent) => text === sent || (sent !== undefined && text.startsWith(`${sent}\n\n[Inline `));

/** The last line that the page has of the chat at hand. */
function lastLine() {
  return { chatId, seen: seen ?? -1 };
}

/** Whether what the agent says now was said before the message went out. A chat that was opened again counts anew. */
const isOlder = ({ after }) => after?.chatId === chatId && seen <= after.seen;

/** The agent took the message that says `text`: its row. `null` when none like that waits: it is drawn as a new one then. */
function takeWaiting(text, delivery) {
  // One that the server has goes before one that says the same and may never have arrived.
  const message = waiting.find((one) => isMadeOf(text, one.sent)) ?? waiting.find((one) => isMadeOf(text, one.out) && !isOlder(one));
  if (!message) return null;
  waiting = waiting.filter((other) => other !== message);
  const { row } = message;
  if (!row?.isConnected) return null;
  settleActivity();
  row.classList.remove("is-waiting");
  row.querySelector(".entry-tag").textContent = delivery === "punch_in" ? "steering" : "task";
  // The typing line goes below it, and a message that still waits too. Its own row stays: words may be marked in it.
  const next = firstWaitingRow();
  if (next && next.compareDocumentPosition(row) & Node.DOCUMENT_POSITION_FOLLOWING) ui.timeline.insertBefore(row, next);
  const end = typingIndicatorEl();
  if (end && end.compareDocumentPosition(row) & Node.DOCUMENT_POSITION_FOLLOWING) {
    end.classList.add("was-here");
    row.after(end);
  }
  return row;
}

/** Puts `messages` back into the box, in their order. The agent did not get them. */
function giveBack(messages, title, why) {
  if (!messages.length) return;
  for (const message of [...messages].reverse()) {
    forgetWaiting(message);
    message.isBack = true;
    if (message.out !== undefined && message.firstSent === false) firstSent = false;
    putBack(message);
  }
  if (!firstSent && !messages[0].firstSent && !waiting.length) forgetTitle();
  if (!isAway()) showMagicToast(title, why, "");
}

/** Nothing was said in this chat after all. */
function forgetTitle() {
  activeThreadTitle = "";
  if (currentView === "session") ui["breadcrumb-view"].textContent = "Chat";
  drawOpenChats();
}

/** The agent was told to stop. What waits now is not run, if the stop comes in time. */
function noteStop() {
  // Only the server of a chat says that it has a message.
  for (const message of waiting) message.isStopped = message.isSent === true || sessionMode !== "live";
}

/** The person stops the agent. A message that is not out yet would start its next turn. */
function holdBack() {
  giveBack(waiting.filter(({ isMine, out }) => isMine && out === undefined), "Message not sent", "The agent was stopped before it went out. It is back in the box.");
  if (sessionMode !== "live") noteStop();
}

/** The agent will not take the messages that `isLost` picks. */
function giveUp(isLost, why = "The agent stopped before it took your message.") {
  const lost = waiting.filter(isLost);
  // Only the page that sent a message has a box to put it back into. After a reload nobody can tell which one it was.
  const mine = lost.filter((message) => message.isMine);
  for (const message of lost.filter((one) => !one.isMine)) {
    waiting = waiting.filter((other) => other !== message);
    if (!message.row) continue;
    message.row.classList.remove("is-waiting");
    message.row.classList.add("is-unused");
    message.row.querySelector(".entry-tag").textContent = "The agent did not get this.";
  }
  giveBack(mine, "Not run", `${why} It is back in the box.`);
}

/** The agent has no room for the message that came to it as the line `inputLine` of its input. */
function haveNoRoom(inputLine) {
  giveUp((message) => message.isSent && message.inputLine === inputLine, "Too many messages wait already.");
}

/** The server refused the message that went out as `text`. */
function forgetRefused(text) {
  const message = waiting.find((one) => one.out === text && !one.isSent);
  if (!message) return;
  forgetWaiting(message);
  if (message.firstSent === false && !waiting.length) forgetTitle();
}

/** The page has all that the server knows. A message the server does not know never arrived. When it does not keep all that
    was said, it names the messages that the agent has `taken`. */
function findLost(taken) {
  for (const { row } of waiting.filter(({ id }) => taken?.includes(id))) {
    if (!row?.isConnected) continue;
    row.remove();
    entries -= 1;
  }
  waiting = waiting.filter(({ id }) => !taken?.includes(id));
  const lost = waiting.filter(({ out, isSent, row }) => (out !== undefined && !isSent) || (isSent && !row));
  const isKnown = ({ wasInAnother, after }) => !wasInAnother && (!startMissing || after?.chatId === chatId);
  giveBack(lost, "Message not sent", lost.every(isKnown) ? "The connection dropped, and the agent did not get it. It is back in the box." : CANNOT_TELL);
}

/** What the page has of the conversation does not go on from here, and is drawn again. What is not out yet stays, unless
    `isAnother` conversation is in the chat now: that must not get what was not written for it. */
function drawAgain(isAnother) {
  // What somebody else sent is told again.
  waiting = waiting.filter(({ isMine }) => isMine);
  if (isAnother) giveBack(waiting.filter(({ out }) => out === undefined), "Message not sent", "Another conversation is in this chat now. It is back in the box.");
  if (entries) clearTimelineEntries();
  question = answerLine = null;
  active = stopping = false;
  drawQuestion();
  const notSent = waiting.filter((message) => !message.isSent);
  for (const message of waiting) Object.assign(message, UNKNOWN, { row: null, startedTurn: false, wasInAnother: message.wasInAnother || isAnother });
  for (const message of notSent) showWaiting(message);
}

let projectOpened = null;
/** Another project is being opened, which ends every chat. What is sent now waits until what this returns is called. */
function holdMessages() {
  let go;
  projectOpened = new Promise((done) => { go = done; });
  return go;
}

/** Ends when what was asked for before in this chat is done, and no other project is being opened. */
const whatRuns = () => Promise.allSettled([pendingAction, projectOpened]);

/** Ends when nothing connects the chat at hand any more. */
async function whenConnected() {
  const here = stayHere();
  for (let work; (work = here(() => connecting)); ) await work;
}

/** Does `run` in this chat once all that was sent before is out, what the page does now is done and the chat is connected. */
function inTurn(run) {
  const before = whatRuns();
  const mine = sending.then(() => before).then(inThisChat(whenConnected)).then(inThisChat(run));
  sending = mine.catch(() => {});
  return mine;
}
