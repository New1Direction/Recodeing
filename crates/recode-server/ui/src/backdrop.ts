/**
 * Pixel-art SVG backdrop engine for Recodeing Studio.
 * Compiled to ../backdrop.js via scripts/build-ui.sh (`bun build`) and served
 * cleanly under strict CSP (createElementNS only; no <style> or style="..." attrs).
 *
 * Turbo-optimized: animated elements are batched into shared GPU-composited `<g class="bk-*">`
 * layers (2-4 layers per scene instead of 60-130 per-element CSS animations) and `render()`
 * memoizes `(backdropId, resolvedMoment)` so repeated theme/font updates skip SVG DOM rebuilds.
 */

export type SceneMoment = "dawn" | "day" | "sunset" | "night";
export type SceneTimeOverride = "auto" | SceneMoment;
export type BackdropId =
  | "rainy-studio"
  | "low-orbit"
  | "sunfield"
  | "moon-keep"
  | "deep-reef"
  | "gas-station"
  | "synth-grid";

export interface MeterSnapshot {
  pct: string;
  tokens: string;
  cost: string;
}

export interface RecodeBackdropApi {
  readonly scenes: readonly BackdropId[];
  resolveMoment(override?: string | null): SceneMoment;
  updateGasStationBoard(meter: MeterSnapshot): void;
  render(
    container: HTMLElement | null | undefined,
    backdropId: string | null | undefined,
    override?: string | null,
    meter?: MeterSnapshot | null,
  ): boolean;
}

declare global {
  interface Window {
    RecodeBackdrop?: RecodeBackdropApi;
  }
  var RecodeBackdrop: RecodeBackdropApi | undefined;
}

const SVG_NS = "http://www.w3.org/2000/svg";

const DEFAULT_METER: MeterSnapshot = {
  pct: "--",
  tokens: "0",
  cost: "$0.00",
};

const SCENE_SKY_PALETTES: Record<SceneMoment, readonly [string, string, string, string]> = {
  dawn: ["#1a1a3a", "#3a2954", "#7a4462", "#c87a6b"],
  day: ["#112a46", "#1d446b", "#2f6b94", "#5ea3bf"],
  sunset: ["#18142c", "#42214b", "#8b365a", "#d97a54"],
  night: ["#070b14", "#0c1324", "#121f38", "#1a2d4f"],
};

type SvgAttrs = Record<string, string | number | null | undefined>;

function svgEl(tag: string, attrs: SvgAttrs = {}, text: string | null = null): SVGElement {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v !== null && v !== undefined && v !== "") {
      el.setAttribute(k, String(v));
    }
  }
  if (text !== null) {
    el.textContent = text;
  }
  return el;
}

export function resolveMoment(override?: string | null): SceneMoment {
  if (override === "dawn" || override === "day" || override === "sunset" || override === "night") {
    return override;
  }
  const hour = new Date().getHours();
  if (hour >= 5 && hour < 8) return "dawn";
  if (hour >= 8 && hour < 17) return "day";
  if (hour >= 17 && hour < 20) return "sunset";
  return "night";
}

export function updateGasStationBoard(meter: MeterSnapshot = DEFAULT_METER): void {
  const ctxEl = document.getElementById("bk-gas-ctx");
  const tokEl = document.getElementById("bk-gas-tok");
  const costEl = document.getElementById("bk-gas-cost");
  if (ctxEl) ctxEl.textContent = `CTX ${meter.pct}`;
  if (tokEl) tokEl.textContent = `TOK ${meter.tokens}`;
  if (costEl) costEl.textContent = meter.cost;
}

function renderRainyStudioScene(svg: SVGElement, moment: SceneMoment): void {
  const sky = SCENE_SKY_PALETTES[moment];
  svg.append(
    svgEl("rect", { x: 0, y: 0, width: 320, height: 42, fill: sky[0] }),
    svgEl("rect", { x: 0, y: 42, width: 320, height: 34, fill: sky[1] }),
    svgEl("rect", { x: 0, y: 76, width: 320, height: 34, fill: sky[2] }),
    svgEl("rect", { x: 0, y: 110, width: 320, height: 70, fill: "#0a0e18" }),
  );
  const towers: ReadonlyArray<readonly [number, number, number, number]> = [
    [10, 48, 28, 72],
    [42, 34, 24, 86],
    [70, 56, 30, 64],
    [108, 40, 26, 80],
    [146, 28, 34, 92],
    [186, 50, 28, 70],
    [220, 36, 32, 84],
    [258, 44, 26, 76],
    [290, 52, 24, 68],
  ];
  const staticWindows = svgEl("g");
  const twinkleWindows = svgEl("g", { class: "bk-twinkle-slow" });
  for (const [bx, by, bw, bh] of towers) {
    svg.append(svgEl("rect", { x: bx, y: by, width: bw, height: bh, fill: "#10192c" }));
    for (let wy = by + 6; wy < by + bh - 12; wy += 10) {
      for (let wx = bx + 4; wx < bx + bw - 5; wx += 7) {
        if ((wx * 7 + wy * 3) % 5 < 2) {
          const win = svgEl("rect", {
            x: wx,
            y: wy,
            width: 3,
            height: 4,
            fill: (wx + wy) % 3 === 0 ? "#f7c772" : "#7fd9e8",
            opacity: 0.72,
          });
          if ((wx + wy) % 4 === 0) twinkleWindows.append(win);
          else staticWindows.append(win);
        }
      }
    }
  }
  svg.append(staticWindows, twinkleWindows);

  const rainFast = svgEl("g", { class: "bk-rain" });
  const rainSlow = svgEl("g", { class: "bk-rain-slow" });
  const drops = [16, 34, 52, 74, 96, 118, 138, 162, 184, 206, 228, 248, 272, 296, 312];
  for (let i = 0; i < drops.length; i++) {
    const drop = svgEl("rect", {
      x: drops[i],
      y: (i * 19) % 70,
      width: 1.5,
      height: i % 2 === 0 ? 11 : 8,
      fill: "#78c8f5",
      opacity: 0.55,
    });
    if (i % 2 === 0) rainFast.append(drop);
    else rainSlow.append(drop);
  }
  const steam = svgEl("g", { class: "bk-drift" });
  steam.append(
    svgEl("rect", { x: 259, y: 101, width: 2, height: 5, fill: "#dbeafe", opacity: 0.45 }),
    svgEl("rect", { x: 263, y: 99, width: 2, height: 5, fill: "#dbeafe", opacity: 0.35 }),
  );
  const plant = svgEl("g", { class: "bk-sway" });
  plant.append(
    svgEl("path", {
      d: "M28 98 v-10 h-4 v-4 h4 v-6 h4 v6 h5 v4 h-5 v10 z",
      fill: "#4ea876",
    }),
  );
  svg.append(
    rainFast,
    rainSlow,
    svgEl("rect", { x: 0, y: 120, width: 320, height: 60, fill: "#111726" }),
    svgEl("rect", { x: 0, y: 118, width: 320, height: 4, fill: "#28354f" }),
    svgEl("rect", { x: 106, y: 0, width: 4, height: 118, fill: "#141c2d" }),
    svgEl("rect", { x: 214, y: 0, width: 4, height: 118, fill: "#141c2d" }),
    svgEl("rect", { x: 24, y: 100, width: 12, height: 18, fill: "#8c5230" }),
    svgEl("rect", { x: 22, y: 98, width: 16, height: 4, fill: "#a6663d" }),
    plant,
    svgEl("rect", { x: 196, y: 92, width: 44, height: 24, fill: "#1b2438" }),
    svgEl("rect", { x: 199, y: 95, width: 38, height: 18, fill: "#1f5a6b" }),
    svgEl("rect", { x: 202, y: 98, width: 18, height: 2, fill: "#7ee8fa" }),
    svgEl("rect", { x: 202, y: 103, width: 26, height: 2, fill: "#a6f0c6" }),
    svgEl("rect", { x: 214, y: 116, width: 8, height: 4, fill: "#25314a" }),
    svgEl("rect", { x: 256, y: 108, width: 10, height: 10, fill: "#d99259" }),
    steam,
  );
}

function renderLowOrbitScene(svg: SVGElement, moment: SceneMoment): void {
  const topSky = moment === "day" ? "#0b162c" : "#05070e";
  const midSky = moment === "sunset" ? "#1d1532" : "#0b1120";
  svg.append(
    svgEl("rect", { x: 0, y: 0, width: 320, height: 95, fill: topSky }),
    svgEl("rect", { x: 0, y: 95, width: 320, height: 85, fill: midSky }),
  );
  const twinkleA = svgEl("g", { class: "bk-twinkle" });
  const twinkleB = svgEl("g", { class: "bk-twinkle-slow" });
  for (let i = 0; i < 42; i++) {
    const star = svgEl("rect", {
      x: (i * 47 + 13) % 316,
      y: (i * 29 + 7) % 108,
      width: i % 6 === 0 ? 2 : 1,
      height: i % 6 === 0 ? 2 : 1,
      fill: i % 5 === 0 ? "#8de4ff" : "#f4f7ff",
    });
    if (i % 2 === 0) twinkleA.append(star);
    else twinkleB.append(star);
  }
  svg.append(
    twinkleA,
    twinkleB,
    svgEl("ellipse", { cx: 160, cy: 230, rx: 245, ry: 118, fill: "#1f6fb8", opacity: 0.34 }),
    svgEl("ellipse", { cx: 160, cy: 235, rx: 242, ry: 114, fill: "#0e3b6e" }),
    svgEl("ellipse", { cx: 160, cy: 242, rx: 238, ry: 108, fill: "#081c36" }),
    svgEl("path", {
      d: "M0 156 Q160 118 320 156",
      fill: "none",
      stroke: moment === "sunset" ? "#ff9b71" : "#67d8ff",
      "stroke-width": 2,
      opacity: 0.68,
    }),
  );
  const lights: ReadonlyArray<readonly [number, number]> = [
    [66, 152],
    [72, 153],
    [118, 144],
    [124, 145],
    [168, 142],
    [212, 146],
    [248, 154],
  ];
  for (const [lx, ly] of lights) {
    svg.append(svgEl("rect", { x: lx, y: ly, width: 2, height: 2, fill: "#ffd97d", opacity: 0.75 }));
  }
  const station = svgEl("g", { class: "bk-drift" });
  station.append(
    svgEl("rect", { x: 204, y: 42, width: 76, height: 3, fill: "#94a3b8" }),
    svgEl("rect", { x: 212, y: 26, width: 12, height: 14, fill: "#1e3a5f" }),
    svgEl("rect", { x: 212, y: 47, width: 12, height: 14, fill: "#1e3a5f" }),
    svgEl("rect", { x: 256, y: 26, width: 12, height: 14, fill: "#1e3a5f" }),
    svgEl("rect", { x: 256, y: 47, width: 12, height: 14, fill: "#1e3a5f" }),
    svgEl("rect", { x: 234, y: 36, width: 16, height: 14, fill: "#cbd5e1" }),
    svgEl("rect", { x: 240, y: 40, width: 3, height: 3, fill: "#38bdf8" }),
  );
  svg.append(station);
}

function renderSunfieldScene(svg: SVGElement, moment: SceneMoment): void {
  const sky: readonly [string, string, string] =
    moment === "night"
      ? ["#0c1528", "#14223d", "#1d3154"]
      : moment === "sunset"
        ? ["#241838", "#6d3254", "#cf7b56"]
        : moment === "dawn"
          ? ["#1a2244", "#48406b", "#b9847c"]
          : ["#1a3e63", "#2b6291", "#5a9ec2"];
  svg.append(
    svgEl("rect", { x: 0, y: 0, width: 320, height: 48, fill: sky[0] }),
    svgEl("rect", { x: 0, y: 48, width: 320, height: 44, fill: sky[1] }),
    svgEl("rect", { x: 0, y: 92, width: 320, height: 40, fill: sky[2] }),
    svgEl("circle", {
      cx: 248,
      cy: 46,
      r: 18,
      fill: moment === "night" ? "#e2e8f0" : "#ffd17a",
      opacity: moment === "night" ? 0.85 : 0.9,
    }),
  );
  const clouds = svgEl("g", { class: "bk-drift" });
  clouds.append(
    svgEl("rect", { x: 32, y: 28, width: 38, height: 8, fill: "#ffffff", opacity: 0.24 }),
    svgEl("rect", { x: 40, y: 22, width: 22, height: 6, fill: "#ffffff", opacity: 0.24 }),
    svgEl("rect", { x: 132, y: 40, width: 46, height: 8, fill: "#ffffff", opacity: 0.2 }),
    svgEl("rect", { x: 144, y: 34, width: 24, height: 6, fill: "#ffffff", opacity: 0.2 }),
  );
  const blades = svgEl("g", { class: "bk-sway" });
  const fireflies = svgEl("g", { class: "bk-twinkle-slow" });
  for (let gx = 8; gx < 316; gx += 18) {
    const gy = 148 + ((gx * 7) % 24);
    blades.append(
      svgEl("rect", {
        x: gx,
        y: gy - 6,
        width: 2,
        height: 6,
        fill: gx % 36 === 8 ? "#f6d365" : "#67b87d",
      }),
    );
    if (gx % 54 === 8) {
      fireflies.append(
        svgEl("rect", {
          x: gx + 4,
          y: gy - 18,
          width: 2,
          height: 2,
          fill: "#fde68a",
        }),
      );
    }
  }
  svg.append(
    clouds,
    svgEl("path", {
      d: "M0 124 Q80 96 170 118 T320 110 L320 180 L0 180 Z",
      fill: moment === "night" ? "#152b29" : "#2d6044",
    }),
    svgEl("path", {
      d: "M0 144 Q110 116 220 140 T320 132 L320 180 L0 180 Z",
      fill: moment === "night" ? "#0f201f" : "#1f4734",
    }),
    blades,
    fireflies,
  );
}

function renderMoonKeepScene(svg: SVGElement, moment: SceneMoment): void {
  const bg: readonly [string, string] =
    moment === "dawn" || moment === "sunset" ? ["#18142b", "#2d2148"] : ["#070912", "#12172b"];
  svg.append(
    svgEl("rect", { x: 0, y: 0, width: 320, height: 92, fill: bg[0] }),
    svgEl("rect", { x: 0, y: 92, width: 320, height: 88, fill: bg[1] }),
  );
  const twinkleFast = svgEl("g", { class: "bk-twinkle" });
  const twinkleSlow = svgEl("g", { class: "bk-twinkle-slow" });
  for (let i = 0; i < 28; i++) {
    const star = svgEl("rect", {
      x: (i * 39 + 9) % 314,
      y: (i * 23 + 6) % 78,
      width: i % 4 === 0 ? 2 : 1,
      height: i % 4 === 0 ? 2 : 1,
      fill: "#e9d5ff",
    });
    if (i % 2 === 0) twinkleFast.append(star);
    else twinkleSlow.append(star);
  }
  const keepTorchesFast = svgEl("g", { class: "bk-twinkle" });
  keepTorchesFast.append(svgEl("rect", { x: 148, y: 90, width: 4, height: 6, fill: "#fbbf24" }));
  const keepTorchesSlow = svgEl("g", { class: "bk-twinkle-slow" });
  keepTorchesSlow.append(
    svgEl("rect", { x: 118, y: 88, width: 4, height: 5, fill: "#fbbf24" }),
    svgEl("rect", { x: 178, y: 92, width: 4, height: 5, fill: "#fbbf24" }),
  );
  const mist = svgEl("g", { class: "bk-drift" });
  mist.append(
    svgEl("rect", { x: 24, y: 128, width: 120, height: 8, fill: "#64748b", opacity: 0.2 }),
    svgEl("rect", { x: 168, y: 132, width: 110, height: 8, fill: "#64748b", opacity: 0.16 }),
  );
  svg.append(
    twinkleFast,
    twinkleSlow,
    svgEl("circle", { cx: 256, cy: 40, r: 16, fill: "#fef3c7" }),
    svgEl("circle", { cx: 263, cy: 36, r: 14, fill: bg[0] }),
    svgEl("path", {
      d: "M0 150 L54 94 L112 132 L176 84 L244 134 L320 96 L320 180 L0 180 Z",
      fill: "#13192c",
    }),
    svgEl("rect", { x: 118, y: 94, width: 64, height: 48, fill: "#1c233a" }),
    svgEl("rect", { x: 112, y: 74, width: 16, height: 68, fill: "#1f2740" }),
    svgEl("rect", { x: 172, y: 78, width: 16, height: 64, fill: "#1f2740" }),
    svgEl("rect", { x: 140, y: 66, width: 20, height: 76, fill: "#242e4d" }),
    keepTorchesFast,
    keepTorchesSlow,
    svgEl("rect", { x: 0, y: 138, width: 320, height: 42, fill: "#0a0e1a" }),
    mist,
  );
}

function renderDeepReefScene(svg: SVGElement, moment: SceneMoment): void {
  const depth: readonly [string, string, string] =
    moment === "day" ? ["#072536", "#051b29", "#03111c"] : ["#041621", "#03101a", "#020910"];
  const swayGroup = svgEl("g", { class: "bk-sway" });
  swayGroup.append(
    svgEl("polygon", { points: "30,0 70,0 110,160 55,160", fill: "#38bdf8", opacity: 0.08 }),
    svgEl("polygon", { points: "165,0 205,0 250,160 190,160", fill: "#2dd4bf", opacity: 0.07 }),
  );
  const kelp: ReadonlyArray<readonly [number, number]> = [
    [24, 52],
    [46, 40],
    [268, 56],
    [288, 44],
  ];
  for (const [kx, kh] of kelp) {
    swayGroup.append(
      svgEl("rect", {
        x: kx,
        y: 164 - kh,
        width: 5,
        height: kh,
        fill: "#115e59",
      }),
    );
  }
  const bubbles = svgEl("g", { class: "bk-bubble" });
  for (let i = 0; i < 14; i++) {
    bubbles.append(
      svgEl("rect", {
        x: 18 + ((i * 23) % 288),
        y: 120 + ((i * 17) % 45),
        width: i % 3 === 0 ? 3 : 2,
        height: i % 3 === 0 ? 3 : 2,
        fill: "#7dd3fc",
        opacity: 0.65,
      }),
    );
  }
  const biolume = svgEl("g", { class: "bk-twinkle" });
  for (let i = 0; i < 16; i++) {
    biolume.append(
      svgEl("rect", {
        x: (i * 29 + 15) % 308,
        y: 44 + ((i * 31) % 105),
        width: 2,
        height: 2,
        fill: i % 2 === 0 ? "#5eead4" : "#38bdf8",
      }),
    );
  }
  svg.append(
    svgEl("rect", { x: 0, y: 0, width: 320, height: 60, fill: depth[0] }),
    svgEl("rect", { x: 0, y: 60, width: 320, height: 64, fill: depth[1] }),
    svgEl("rect", { x: 0, y: 124, width: 320, height: 56, fill: depth[2] }),
    svgEl("path", { d: "M0 156 Q80 144 160 156 T320 150 L320 180 L0 180 Z", fill: "#071f2e" }),
    swayGroup,
    bubbles,
    biolume,
  );
}

function renderGasStationScene(
  svg: SVGElement,
  moment: SceneMoment,
  meter: MeterSnapshot,
): void {
  const sky: readonly [string, string, string] =
    moment === "sunset"
      ? ["#171126", "#421e4a", "#8f3b5b"]
      : moment === "dawn"
        ? ["#12162e", "#2b2854", "#6e4e73"]
        : ["#070912", "#101428", "#1a1f3c"];
  svg.append(
    svgEl("rect", { x: 0, y: 0, width: 320, height: 52, fill: sky[0] }),
    svgEl("rect", { x: 0, y: 52, width: 320, height: 48, fill: sky[1] }),
    svgEl("rect", { x: 0, y: 100, width: 320, height: 34, fill: sky[2] }),
    svgEl("rect", { x: 0, y: 134, width: 320, height: 46, fill: "#0c101b" }),
    svgEl("rect", { x: 0, y: 152, width: 320, height: 2, fill: "#eab308", opacity: 0.32 }),
  );
  const starsFast = svgEl("g", { class: "bk-twinkle" });
  const starsSlow = svgEl("g", { class: "bk-twinkle-slow" });
  for (let i = 0; i < 20; i++) {
    const star = svgEl("rect", {
      x: (i * 41 + 11) % 310,
      y: (i * 19 + 7) % 62,
      width: 1.5,
      height: 1.5,
      fill: "#f8fafc",
    });
    if (i % 2 === 0) starsFast.append(star);
    else starsSlow.append(star);
  }
  svg.append(starsFast, starsSlow);
  for (const px of [18, 86, 178]) {
    svg.append(
      svgEl("rect", { x: px, y: 94, width: 2, height: 40, fill: "#1e293b" }),
      svgEl("rect", { x: px - 5, y: 98, width: 12, height: 2, fill: "#1e293b" }),
    );
  }
  svg.append(
    svgEl("rect", { x: 34, y: 96, width: 126, height: 10, fill: "#1e293b" }),
    svgEl("rect", { x: 34, y: 96, width: 126, height: 3, fill: "#ff4ecd" }),
    svgEl("rect", { x: 38, y: 106, width: 118, height: 26, fill: "#fde68a", opacity: 0.14 }),
    svgEl("rect", { x: 46, y: 106, width: 5, height: 28, fill: "#334155" }),
    svgEl("rect", { x: 142, y: 106, width: 5, height: 28, fill: "#334155" }),
    svgEl("rect", { x: 74, y: 116, width: 12, height: 18, fill: "#e11d48" }),
    svgEl("rect", { x: 76, y: 118, width: 8, height: 5, fill: "#67e8f9" }),
    svgEl("rect", { x: 108, y: 116, width: 12, height: 18, fill: "#e11d48" }),
    svgEl("rect", { x: 110, y: 118, width: 8, height: 5, fill: "#67e8f9" }),
    svgEl("rect", { x: 244, y: 88, width: 5, height: 46, fill: "#334155" }),
    svgEl("rect", {
      x: 214,
      y: 40,
      width: 66,
      height: 48,
      rx: 3,
      fill: "#0d1324",
      stroke: "#ff4ecd",
      "stroke-width": 1.5,
    }),
    svgEl("rect", { x: 217, y: 43, width: 60, height: 10, fill: "#28133a" }),
    svgEl(
      "text",
      {
        x: 247,
        y: 50.5,
        fill: "#ff79d6",
        "font-size": 6,
        "font-family": "monospace",
        "font-weight": "bold",
        "text-anchor": "middle",
      },
      "RECODE-MART",
    ),
    svgEl(
      "text",
      {
        id: "bk-gas-ctx",
        x: 220,
        y: 63,
        fill: "#6ef3c5",
        "font-size": 7,
        "font-family": "monospace",
        "font-weight": "bold",
      },
      `CTX ${meter.pct}`,
    ),
    svgEl(
      "text",
      {
        id: "bk-gas-tok",
        x: 220,
        y: 73,
        fill: "#7dd3fc",
        "font-size": 7,
        "font-family": "monospace",
      },
      `TOK ${meter.tokens}`,
    ),
    svgEl(
      "text",
      {
        id: "bk-gas-cost",
        x: 220,
        y: 83,
        fill: "#fde047",
        "font-size": 7.5,
        "font-family": "monospace",
        "font-weight": "bold",
      },
      meter.cost,
    ),
  );
}

function renderSynthGridScene(svg: SVGElement, moment: SceneMoment): void {
  const sky = moment === "sunset" ? "#1e0c2e" : "#0b0718";
  svg.append(
    svgEl("rect", { x: 0, y: 0, width: 320, height: 104, fill: sky }),
    svgEl("rect", { x: 0, y: 104, width: 320, height: 76, fill: "#090414" }),
  );
  const stars = svgEl("g", { class: "bk-twinkle" });
  for (let i = 0; i < 24; i++) {
    stars.append(
      svgEl("rect", {
        x: (i * 43 + 7) % 315,
        y: (i * 19 + 5) % 68,
        width: 1.5,
        height: 1.5,
        fill: "#f0abfc",
      }),
    );
  }
  svg.append(stars, svgEl("circle", { cx: 160, cy: 96, r: 30, fill: "#ff4d9e" }));
  for (const sy of [86, 92, 97, 101]) {
    svg.append(svgEl("rect", { x: 126, y: sy, width: 68, height: 2.2, fill: sky }));
  }
  svg.append(
    svgEl("path", {
      d: "M0 104 L46 84 L92 100 L144 82 L198 98 L254 80 L320 104 Z",
      fill: "#130926",
    }),
    svgEl("line", { x1: 0, y1: 104, x2: 320, y2: 104, stroke: "#38bdf8", "stroke-width": 1.2 }),
  );
  for (const hy of [112, 122, 134, 148, 164]) {
    svg.append(
      svgEl("line", {
        x1: 0,
        y1: hy,
        x2: 320,
        y2: hy,
        stroke: "#a855f7",
        "stroke-width": 0.8,
        opacity: 0.48,
      }),
    );
  }
  for (let gx = -160; gx <= 480; gx += 40) {
    svg.append(
      svgEl("line", {
        x1: 160,
        y1: 104,
        x2: gx,
        y2: 180,
        stroke: "#38bdf8",
        "stroke-width": 0.7,
        opacity: 0.42,
      }),
    );
  }
}

type SceneRenderer = (svg: SVGElement, moment: SceneMoment, meter: MeterSnapshot) => void;

const BACKDROP_RENDERERS: Record<BackdropId, SceneRenderer> = {
  "rainy-studio": (svg, moment) => renderRainyStudioScene(svg, moment),
  "low-orbit": (svg, moment) => renderLowOrbitScene(svg, moment),
  sunfield: (svg, moment) => renderSunfieldScene(svg, moment),
  "moon-keep": (svg, moment) => renderMoonKeepScene(svg, moment),
  "deep-reef": (svg, moment) => renderDeepReefScene(svg, moment),
  "gas-station": renderGasStationScene,
  "synth-grid": (svg, moment) => renderSynthGridScene(svg, moment),
};

function isBackdropId(value: string): value is BackdropId {
  return Object.prototype.hasOwnProperty.call(BACKDROP_RENDERERS, value);
}

export function render(
  container: HTMLElement | null | undefined,
  backdropId: string | null | undefined,
  override: string | null = "auto",
  meter?: MeterSnapshot | null,
): boolean {
  if (!container) return false;
  if (!backdropId || !isBackdropId(backdropId)) {
    delete container.dataset?.bkSceneKey;
    container.hidden = true;
    container.replaceChildren();
    return false;
  }
  const activeMeter = meter ?? DEFAULT_METER;
  const resolvedMoment = resolveMoment(override);
  const sceneKey = `${backdropId}:${resolvedMoment}`;
  if (container.dataset?.bkSceneKey === sceneKey && container.firstElementChild) {
    container.hidden = false;
    if (backdropId === "gas-station") {
      updateGasStationBoard(activeMeter);
    }
    return true;
  }
  const svg = svgEl("svg", {
    viewBox: "0 0 320 180",
    preserveAspectRatio: "xMidYMid slice",
    "shape-rendering": "crispEdges",
  });
  BACKDROP_RENDERERS[backdropId](svg, resolvedMoment, activeMeter);
  container.replaceChildren(svg);
  if (container.dataset) container.dataset.bkSceneKey = sceneKey;
  if (backdropId === "gas-station") {
    updateGasStationBoard(activeMeter);
  }
  return true;
}

const recodeBackdrop: RecodeBackdropApi = {
  scenes: Object.keys(BACKDROP_RENDERERS) as BackdropId[],
  resolveMoment,
  updateGasStationBoard,
  render,
};

globalThis.RecodeBackdrop = recodeBackdrop;
