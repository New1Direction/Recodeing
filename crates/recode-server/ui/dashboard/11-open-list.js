/* The list on the left: the chats that are open on this page, the newest first, and below them saved ones that are not.
   And the line over the message box that says which chat gets the message, when there are several. */

const MOST_SAVED = 5;
/** What the server says of the saved conversations, the newest first. */
let savedTakes = [];

const nameOf = (take) => take.title || take.preview || "Saved conversation";

/** What a chat is called. A conversation whose beginning the page does not have is called as it was saved. */
function titleOf(chat) {
  const its = stateOf(chat);
  const saved = savedTakes.find((take) => take.id === its.takeId);
  return safe((its.startMissing && saved && nameOf(saved)) || its.activeThreadTitle || (saved ? nameOf(saved) : "New chat"));
}

/** What stands at the top of the page for the chat on the screen. */
function nameAtTop() {
  const name = titleOf(shown);
  return name === "New chat" ? "Chat" : name;
}

/** What the agent of a chat does, as far as somebody has to know who looks at another one. */
function doingOf(chat) {
  const { question: asks, active: works, stopping: stops, statusWords: [label] } = stateOf(chat);
  if (asks) return "Needs your answer";
  if (stops) return "Stopping";
  return works ? "Working" : /^(Interrupted|Turn failed|Not started)$/.test(label) ? label : "";
}

/** The buttons of the list, by the chat or by the id of the saved conversation. They stay the same ones. */
const listed = new Map();

function buttonFor(key) {
  if (!listed.has(key)) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "rail-conv-item";
    button.append(...["rail-conv-title", "rail-conv-age"].map((name) => {
      const part = document.createElement("span");
      part.className = name;
      return part;
    }));
    listed.set(key, button);
  }
  return listed.get(key);
}

/** What has not changed is not touched: the pointer may be on it. */
const say = (place, words) => { if (place.textContent !== words) place.textContent = words; };

/** Every chat that can be opened here: first those that are open on this page, then the saved ones, the newest first. */
function allChats() {
  const here = new Set(openChats.flatMap((chat) => [stateOf(chat).chatId, stateOf(chat).takeId]));
  const elsewhere = savedTakes.filter((take) => !here.has(take.id) && !here.has(take.open?.chat ?? take.id));
  return [
    ...(sessionMode === "live" ? openChats : []).map((chat) => ({ key: chat, title: titleOf(chat), does: doingOf(chat), about: "" })),
    ...elsewhere.map((take) => ({
      key: take.id, title: safe(nameOf(take)), about: safe(take.preview || ""),
      does: take.open?.state === "working" ? "Working" : formatRelativeAge(take.updated_ms),
    })),
  ];
}

/** Opens one of `allChats` by its key. */
function goToChat(key) {
  if (typeof key === "string") return void resumeTake(key);
  switchView("session");
  show(key);
}

function drawOpenChats() {
  const list = ui["rail-convs-list"];
  if (!list) return;
  const isSaved = ({ key }) => typeof key === "string";
  const every = allChats();
  const items = [...every.filter((one) => !isSaved(one)), ...every.filter(isSaved).slice(0, MOST_SAVED)];
  const buttons = items.map(({ key, title, does }) => {
    const button = buttonFor(key);
    say(button.children[0], title);
    say(button.children[1], does);
    button.title = does ? `${title} · ${does}` : title;
    button.classList.toggle("needs-you", does === "Needs your answer");
    if (key === shown) button.setAttribute("aria-current", "true");
    else button.removeAttribute("aria-current");
    return button;
  });
  buttons.forEach((button, at) => {
    if (list.children[at] !== button) list.insertBefore(button, list.children[at] ?? null);
  });
  for (const [key, button] of listed) {
    if (buttons.includes(button)) continue;
    button.remove();
    listed.delete(key);
  }
  list.hidden = buttons.length === 0;
  if (currentView === "session") say(ui["breadcrumb-view"], nameAtTop());
  drawChatLabel();
  keepChatsSoon();
  globalThis.RecodeDebugger?.changeChat();
}

/** The saved conversations are there again. */
function renderRailConversations(takes) {
  savedTakes = takes;
  drawOpenChats();
}

const chatLabel = document.createElement("p");
chatLabel.id = "composer-chat";
chatLabel.className = "composer-chat";
chatLabel.hidden = true;
thePlaces.prompt?.before(chatLabel);
thePlaces.prompt?.setAttribute("aria-describedby", chatLabel.id);

/** Which chat gets what is typed. With one chat there is nothing to tell apart. */
function drawChatLabel() {
  chatLabel.hidden = openChats.length < 2;
  say(chatLabel, chatLabel.hidden ? "" : `To: ${titleOf(shown)}`);
}

// The marked words and the cursor stay where they are until the click.
ui["rail-convs-list"]?.addEventListener("mousedown", (event) => event.preventDefault());
ui["rail-convs-list"]?.addEventListener("click", (event) => {
  const button = event.target.closest?.(".rail-conv-item");
  const [key] = [...listed].find(([, one]) => one === button) ?? [];
  if (key) goToChat(key);
});
