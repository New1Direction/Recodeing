# Rules

Uphill writes these rules from each metric's `description`. Write code that meets them. `uphill` scores each metric against its target, and `uphill --compare HEAD --compact` lists what a change made worse.

## Footprint

- Keep the page's first load small. Load a script or stylesheet when its view opens, not at start. At most 150 kB.
- Keep each file the page loads at start small. Split out what only one view uses. At most 20 kB.
- Keep the release binary small. Add a crate only when no crate already in the build does the job. At most 20 MB.

## Speed

- Start the command line fast. Do no work before parsing the arguments that need it. At most 1.5 ms.
- Have the dashboard ready fast. Load settings and history after the listener is up. At most 10 ms.
- Answer each local request in microseconds. Serve page files from memory, compressed once. At most 15 µs.

## Correctness

- Keep every test of the dashboard's server passing.
- Keep every test of the page's scripts passing.
- Write no `unwrap` or `expect` outside tests and build.rs. Return a coded error, or make the invariant a type.
- Fix every clippy finding.
