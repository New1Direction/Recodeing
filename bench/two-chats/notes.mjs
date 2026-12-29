// What was tried and whether it held. A step that throws has failed, and the test goes on.
import path from 'node:path';
import { clock } from './model.mjs';

export class Notes {
  constructor({ tell = () => {}, pictures = null }) {
    Object.assign(this, { tell, pictures });
    /** { part, what, at, ok, ms, why } */
    this.checks = [];
    this.part = '';
  }

  /** Writes down how `run` went. It gives true or false, or `{ ok, ms, why }`. */
  async step(what, run, tab) {
    let result;
    try {
      result = await run();
      if (typeof result !== 'object' || result === null) result = { ok: Boolean(result) };
    } catch (error) {
      result = { ok: false, why: error.message.split('\n')[0] };
    }
    this.checks.push({ part: this.part, what, at: clock(), ...result });
    if (!result.ok) {
      this.tell(`  ${this.part}: ${what}: ${result.why ?? 'no'}`);
      const words = `${this.part} ${String(this.checks.length).padStart(3, '0')} ${what}`.replace(/[^a-z0-9]+/gi, '-').slice(0, 70);
      if (this.pictures && tab) await tab.picture(path.join(this.pictures, `${words}.png`)).catch(() => {});
    }
    return result;
  }
}
