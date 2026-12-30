"use strict";
// Four first tasks for a new person, for whoever wants to offer them (`RecodeHomeQuickstart`).
// Home draws its own first steps (`rebot-home.js`) and does not show these.
(() => {
  const BLUEPRINTS = [
    {
      id: "fullstack-app",
      icon: "database",
      title: "An app with its own data",
      meta: "From an idea, with a preview beside the chat",
      run(area) {
        if (globalThis.RecodeAppCreator?.openNewApp) {
          globalThis.RecodeAppCreator.openNewApp();
          return;
        }
        fillHomeArea(
          area,
          "Build an interactive full-stack task & notes board with live search, filters, and persisted RecodeDB collections.",
        );
      },
    },
    {
      id: "landing-page",
      icon: "desktop",
      title: "A page with a waiting list",
      meta: "Looked at on a big and a small screen",
      run(area) {
        fillHomeArea(
          area,
          "Create a clean, responsive product landing page with an interactive pricing toggle, waitlist signup persisted in RecodeDB, and verify desktop + mobile layouts with verify_ui.",
        );
      },
    },
    {
      id: "fix-tests",
      icon: "check",
      title: "Repair failing tests",
      meta: "Runs them, finds the cause, and shows that they pass",
      run(area) {
        fillHomeArea(
          area,
          "Run the workspace test suite, diagnose any failing tests or build warnings from first principles, fix the root cause, and verify everything passes.",
        );
      },
    },
    {
      id: "codebase-tour",
      icon: "compass",
      title: "Step by step",
      meta: "A walk through the changes in this project",
      run(area) {
        if (globalThis.RecodeFileTour?.open) {
          globalThis.RecodeFileTour.open("working");
          return;
        }
        fillHomeArea(
          area,
          "Give me a concise 5-chapter architectural tour of this repository with exact file:line citations.",
        );
      },
    },
  ];

  function fillHomeArea(area, promptText) {
    if (!area) return;
    area.value = promptText;
    area.dispatchEvent(new Event("input", { bubbles: true }));
    area.focus();
  }

  function enhanceHomeShell() {
    // Home has its own first steps, and nothing twice.
  }

  globalThis.RecodeHomeQuickstart = {
    BLUEPRINTS,
    enhanceHomeShell,
  };
})();
