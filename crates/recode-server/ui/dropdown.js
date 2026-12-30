"use strict";
// RecodeDropdown: a listbox that drives a hidden native <select>, so code that reads or sets
// `select.value` and listens for `change` keeps working. A long one has a search box. One that is open
// follows changes of its options without closing.
(() => {
  const TYPEAHEAD_RESET_MS = 600;
  const LIST_GAP_PX = 4;
  const LIST_MAX_HEIGHT_PX = 288;
  const LIST_MIN_HEIGHT_PX = 120;
  const LIST_MIN_WIDTH_PX = 264;
  const VIEWPORT_MARGIN_PX = 8;
  const SEARCH_FROM = 12;
  const SELECT_QUERY = "select:not([multiple]):not([data-native])";

  const make = (tag, className, text) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  };

  // ---- Dropdown ---------------------------------------------------------------------------

  const enhanced = new WeakMap();
  let listCounter = 0;
  let openDropdown = null;

  function enhance(select) {
    if (!select) return null;
    const existing = enhanced.get(select);
    if (existing) return existing;

    const wrap = make("div", "dd");
    const button = make("button", "dd-btn");
    button.type = "button";
    button.setAttribute("aria-haspopup", "listbox");
    button.setAttribute("aria-expanded", "false");
    const labelledBy = select.getAttribute("aria-labelledby");
    const ariaLabel = select.getAttribute("aria-label");
    if (labelledBy) button.setAttribute("aria-labelledby", labelledBy);
    else if (ariaLabel) button.setAttribute("aria-label", ariaLabel);
    const label = make("span", "dd-label");
    const note = make("span", "dd-note");
    button.append(label, note, make("span", "dd-chev"));
    wrap.append(button);
    select.after(wrap);
    select.classList.add("dd-native");
    select.tabIndex = -1;
    select.setAttribute("aria-hidden", "true");

    const listId = `dd-list-${++listCounter}`;
    let list = null;
    /** The box to search in, above the options of a long list. */
    let search = null;
    let rows = null;
    /** The options that the search leaves. */
    let shown = [];
    let activeIndex = -1;
    /** What the active option is called, to find it again when the options are other ones. */
    let activeName = "";
    let typed = "";
    let typedAt = 0;

    const options = () => Array.from(select.options);

    const refresh = () => {
      const all = options();
      const chosen = all[select.selectedIndex];
      label.textContent = chosen
        ? chosen.textContent
        : select.dataset.placeholder || "Nothing to choose yet";
      note.textContent = chosen?.dataset.note || "";
      button.disabled = select.disabled || all.length === 0;
      wrap.hidden = select.hidden;
    };

    const optionNodes = () => (list ? Array.from(list.querySelectorAll(".dd-opt")) : []);
    const nameOf = (option) =>
      `${option.parentElement?.label || ""} ${option.textContent} ${option.dataset.note || ""}`;

    const setActive = (index, scrolls = true) => {
      activeIndex = index;
      const option = options()[index];
      activeName = option ? nameOf(option) : "";
      for (const holder of [button, search]) holder?.removeAttribute("aria-activedescendant");
      for (const node of optionNodes()) {
        const isActive = Number(node.dataset.index) === index;
        node.dataset.active = isActive ? "true" : "false";
        if (isActive) {
          (search || button).setAttribute("aria-activedescendant", node.id);
          if (scrolls) node.scrollIntoView({ block: "nearest" });
        }
      }
    };

    /** The next option that is shown and can be chosen. From one that is not shown: the first, or the last. */
    const step = (from, direction) => {
      const usable = shown.filter((option) => !option.disabled).map((option) => option.index);
      const at = usable.indexOf(from);
      if (at < 0) return usable.at(direction > 0 ? 0 : -1) ?? -1;
      return usable[(at + direction + usable.length) % usable.length];
    };

    const place = () => {
      const rect = button.getBoundingClientRect();
      const width = Math.min(
        Math.max(rect.width, LIST_MIN_WIDTH_PX),
        window.innerWidth - 2 * VIEWPORT_MARGIN_PX,
      );
      const left = Math.min(
        Math.max(VIEWPORT_MARGIN_PX, rect.left),
        window.innerWidth - width - VIEWPORT_MARGIN_PX,
      );
      // Width first: it decides how the rows wrap, and so how tall the list is.
      list.style.width = `${width}px`;
      list.style.left = `${left}px`;
      const height = Math.min(list.scrollHeight + 2, LIST_MAX_HEIGHT_PX);
      const below = window.innerHeight - rect.bottom - VIEWPORT_MARGIN_PX - LIST_GAP_PX;
      const above = rect.top - VIEWPORT_MARGIN_PX - LIST_GAP_PX;
      const goesUp = below < height && above > below;
      list.dataset.side = goesUp ? "top" : "bottom";
      list.style.maxHeight = `${Math.max(LIST_MIN_HEIGHT_PX, Math.min(height, goesUp ? above : below))}px`;
      // The box stays where it is while a search leaves fewer rows.
      if (search) list.style.minHeight = list.style.maxHeight;
      if (goesUp) {
        list.style.top = "";
        list.style.bottom = `${window.innerHeight - rect.top + LIST_GAP_PX}px`;
      } else {
        list.style.bottom = "";
        list.style.top = `${rect.bottom + LIST_GAP_PX}px`;
      }
    };

    const addOption = (option) => {
      const node = make("div", "dd-opt");
      node.id = `${listId}-o${option.index}`;
      node.setAttribute("role", "option");
      node.dataset.index = String(option.index);
      node.setAttribute("aria-selected", option.index === select.selectedIndex ? "true" : "false");
      if (option.disabled) node.setAttribute("aria-disabled", "true");
      node.append(make("span", "dd-opt-label", option.textContent));
      if (option.dataset.note) node.append(make("span", "dd-note", option.dataset.note));
      node.append(make("span", "dd-check"));
      rows.append(node);
    };

    /** Puts the options that have every word of the search into the open list. */
    const fill = () => {
      const words = (search?.value || "").toLowerCase().split(/\s+/).filter(Boolean);
      shown = options().filter((option) => {
        const name = nameOf(option).toLowerCase();
        return words.every((word) => name.includes(word));
      });
      rows.replaceChildren();
      let group = select;
      for (const option of shown) {
        if (option.parentElement !== group) {
          group = option.parentElement;
          if (group.tagName === "OPTGROUP") rows.append(make("div", "dd-group", group.label));
        }
        addOption(option);
      }
      if (shown.length > 0) return;
      const none = select.dataset.placeholder || "Nothing to choose yet";
      rows.append(make("div", "dd-empty", words.length > 0 ? "Nothing matches" : none));
    };

    const addSearch = () => {
      search = make("input", "dd-search");
      search.type = "text";
      search.autocomplete = "off";
      search.spellcheck = false;
      search.placeholder = `Search ${options().length}`;
      search.setAttribute("aria-label", "Search");
      search.setAttribute("role", "combobox");
      search.setAttribute("aria-autocomplete", "list");
      search.setAttribute("aria-expanded", "true");
      search.setAttribute("aria-controls", listId);
      search.addEventListener("keydown", onKey);
      search.addEventListener("input", () => {
        fill();
        list.scrollTop = 0;
        const stays = shown.some((option) => option.index === activeIndex);
        setActive(stays && search.value.trim() ? activeIndex : step(-1, 1));
      });
      list.append(search);
    };

    const onOutsidePointer = (event) => {
      if (!list || list.contains(event.target) || wrap.contains(event.target)) return;
      close(false);
    };
    const onViewportChange = (event) => {
      if (list && event.target instanceof Node && list.contains(event.target)) return;
      // A phone's keyboard, which comes for the search box, makes the page smaller.
      if (event.type === "resize" && search && document.activeElement === search) place();
      else close(false);
    };

    function close(returnFocus) {
      if (!list) return;
      list.remove();
      list = search = rows = null;
      shown = [];
      activeIndex = -1;
      activeName = "";
      openDropdown = null;
      button.setAttribute("aria-expanded", "false");
      button.removeAttribute("aria-activedescendant");
      button.removeAttribute("aria-controls");
      document.removeEventListener("pointerdown", onOutsidePointer, true);
      window.removeEventListener("resize", onViewportChange);
      window.removeEventListener("scroll", onViewportChange, true);
      if (returnFocus) button.focus();
    }

    function open() {
      if (list || button.disabled) return;
      if (openDropdown) openDropdown(false);
      list = make("div", "dd-list");
      if (options().length >= SEARCH_FROM) addSearch();
      rows = make("div", "dd-rows");
      rows.id = listId;
      rows.setAttribute("role", "listbox");
      list.append(rows);
      fill();
      // The panel closes on any click outside it, and this list lives outside it.
      list.addEventListener("click", (event) => {
        event.stopPropagation();
        const node = event.target.closest?.(".dd-opt");
        if (node && node.getAttribute("aria-disabled") !== "true") choose(Number(node.dataset.index));
      });
      list.addEventListener("pointermove", (event) => {
        const node = event.target.closest?.(".dd-opt");
        if (node && node.getAttribute("aria-disabled") !== "true") {
          const index = Number(node.dataset.index);
          if (index !== activeIndex) setActive(index);
        }
      });
      document.body.append(list);
      place();
      button.setAttribute("aria-expanded", "true");
      button.setAttribute("aria-controls", listId);
      openDropdown = close;
      setActive(select.selectedIndex >= 0 ? select.selectedIndex : step(-1, 1));
      // On a touch screen this would bring up the keyboard over the list.
      if (search && !window.matchMedia("(pointer: coarse)").matches) search.focus({ preventScroll: true });
      document.addEventListener("pointerdown", onOutsidePointer, true);
      window.addEventListener("resize", onViewportChange);
      window.addEventListener("scroll", onViewportChange, true);
    }

    function choose(index) {
      const changed = index !== select.selectedIndex;
      select.selectedIndex = index;
      refresh();
      close(true);
      if (changed) select.dispatchEvent(new Event("change", { bubbles: true }));
    }

    const typeahead = (char) => {
      const now = Date.now();
      typed = now - typedAt > TYPEAHEAD_RESET_MS ? char : typed + char;
      typedAt = now;
      const match = options().find(
        (option) => !option.disabled && option.textContent.toLowerCase().startsWith(typed),
      );
      if (!match) return;
      if (list) setActive(match.index);
      else choose(match.index);
    };

    button.addEventListener("click", (event) => {
      event.stopPropagation();
      if (list) close(false);
      else open();
    });

    button.addEventListener("keydown", onKey);

    function onKey(event) {
      const { key } = event;
      // Letters, spaces and the keys that move in a line belong to the search box.
      const writes = event.currentTarget === search;
      if (event.isComposing) return;
      if (key === "Escape") {
        if (!list) return;
        event.preventDefault();
        event.stopPropagation();
        close(true);
        return;
      }
      if (key === "Tab") {
        // From the search box, which goes away, the next stop is the one after the button.
        close(writes);
        return;
      }
      if (key === "ArrowDown" || key === "ArrowUp") {
        event.preventDefault();
        if (!list) open();
        else setActive(step(activeIndex, key === "ArrowDown" ? 1 : -1));
        return;
      }
      if (key === "Home" || key === "End") {
        if (!list || writes) return;
        event.preventDefault();
        setActive(key === "Home" ? step(-1, 1) : step(-1, -1));
        return;
      }
      if (key === "Enter" || (key === " " && !writes)) {
        event.preventDefault();
        if (!list) open();
        else if (activeIndex >= 0) choose(activeIndex);
        return;
      }
      if (!writes && key.length === 1 && !event.metaKey && !event.ctrlKey && !event.altKey) {
        typeahead(key.toLowerCase());
      }
    }

    // Code elsewhere sets `select.value` directly, which fires no event.
    const nativeValue = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value");
    if (nativeValue?.get && nativeValue.set) {
      Object.defineProperty(select, "value", {
        configurable: true,
        get() {
          return nativeValue.get.call(select);
        },
        set(next) {
          nativeValue.set.call(select, next);
          refresh();
        },
      });
    }
    select.addEventListener("change", refresh);
    new MutationObserver(() => {
      refresh();
      if (!list) return;
      if (button.disabled || wrap.hidden) {
        close(false);
        return;
      }
      const { scrollTop } = list;
      const wasActive = activeName;
      fill();
      list.scrollTop = scrollTop;
      const same = shown.find((option) => nameOf(option) === wasActive);
      const chosen = shown.find((option) => option.index === select.selectedIndex);
      setActive((same || chosen)?.index ?? step(-1, 1), false);
    }).observe(select, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["disabled", "label", "hidden"],
    });

    refresh();
    const api = { refresh, open, close: () => close(false), button };
    enhanced.set(select, api);
    return api;
  }

  globalThis.RecodeDropdown = {
    enhance,
    // Every single-choice <select> in the app, now and when one is added later.
    enhanceEverywhere() {
      const each = (r) => {
        if (r.tagName === "SELECT") { if (r.matches?.(SELECT_QUERY)) enhance(r); return; }
        for (const s of r.getElementsByTagName?.("select") || []) if (s.matches?.(SELECT_QUERY)) enhance(s);
      };
      each(document);
      new MutationObserver((rs) => {
        for (const r of rs) for (const n of r.addedNodes) if (n.nodeType === 1 && (n.tagName === "SELECT" || n.firstElementChild)) each(n);
      }).observe(document.body, { childList: true, subtree: true });
    },
    closeAll() {
      if (openDropdown) openDropdown(false);
    },
  };
})();
