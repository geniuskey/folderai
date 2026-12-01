import { signal } from "@preact/signals";

export type View = "details" | "icons";
export type ChartView = "sunburst" | "treemap";
export type Layout = {
  side: number; files: number; name: number; modified: number; type: number; view: View; chart: ChartView;
};

const KEY = "layout";
const DEFAULTS: Layout = {
  side: 250, files: 540, name: 420, modified: 160, type: 170, view: "details", chart: "sunburst",
};

function restore(): Layout {
  try {
    return { ...DEFAULTS, ...JSON.parse(localStorage.getItem(KEY) ?? "{}") };
  } catch {
    return DEFAULTS;
  }
}

export const layout = signal<Layout>(restore());

export function setLayout(change: Partial<Layout>) {
  layout.value = { ...layout.peek(), ...change };
  try {
    localStorage.setItem(KEY, JSON.stringify(layout.peek()));
  } catch {
    // Sizes still apply until the app closes.
  }
}
