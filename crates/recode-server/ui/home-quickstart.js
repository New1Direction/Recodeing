"use strict";
// Curated starter blueprints catalog (`RecodeHomeQuickstart`).
// Home keeps a single calm 3-tile `.rebot-starters` grid and a single-line connect banner from
// `rebot-home.js` without injecting extra grids or stacked quick-connect forms. Pure DOM APIs only.
(() => {
  const BLUEPRINTS = [
    {
      id: "fullstack-app",
      icon: "database",
      title: "Full-Stack App + DB",
      meta: "Zero-repo app with live preview & RecodeDB",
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
      title: "Landing Page + Waitlist",
      meta: "Responsive desktop & mobile UI verified visually",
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
      title: "Audit & Fix Failing Tests",
      meta: "Run test suite, diagnose root cause & prove green",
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
      title: "5-Chapter Codebase Tour",
      meta: "Understand architecture & active working-tree diffs",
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
    // Intentionally calm: `rebot-home.js` already renders the 3-tile starter row and
    // single-line Models banner without visual duplication.
  }

  globalThis.RecodeHomeQuickstart = {
    BLUEPRINTS,
    enhanceHomeShell,
  };
})();
