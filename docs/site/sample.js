// Invented sample data. Sizes are in GB; every total is computed from them.
const raw = ["D:\\Work", [
  ["Footage", [
    ["Iceland trip", [["raw-001.mov", 38, "2023-06-11"], ["raw-002.mov", 31, "2023-06-12"], ["drone.mp4", 14, "2023-06-14"]]],
    ["Launch video", [["launch-final.mp4", 12, "2026-03-02"], ["launch-final-v2.mp4", 12, "2026-03-04"], ["launch-FINAL-ok.mp4", 11, "2026-03-05"]]],
    ["Archive 2019", [["ceremony.mov", 19, "2019-05-18"], ["backstage.mov", 11, "2019-05-18"]]],
  ]],
  ["Virtual machines", [["win10-test.vhdx", 52, "2022-01-20"], ["ubuntu.vhdx", 32, "2026-10-08"]]],
  ["Photos", [
    ["2025", [["Seoul", 9, "2025-10-03", 1], ["Jeju", 8, "2025-05-21", 1], ["Family", 7, "2025-12-25", 1]]],
    ["2022", [["Wedding", 12, "2022-09-17", 1], ["Busan", 8, "2022-07-30", 1]]],
    ["2018", [["Scans", 10, "2018-11-04", 1], ["Old phone", 7, "2018-02-09", 1]]],
  ]],
  ["Projects", [
    ["render-cache", [["frames-a", 7, "2026-08-01", 1], ["frames-b", 7, "2026-08-02", 1], ["frames-c", 6, "2026-08-03", 1], ["frames-d", 6, "2026-08-03", 1]]],
    ["game-prototype", [["assets", 7, "2026-11-12", 1], ["builds", 4, "2026-11-20", 1]]],
    ["website", 6, "2026-11-24", 1],
  ]],
  ["Downloads", [["dataset.zip", 14.6, "2024-02-27"], ["installer.iso", 6.2, "2023-08-15"], ["webinar.mp4", 5.1, "2025-01-30"], ["fonts.zip", 3.1, "2025-03-11"]]],
  ["Documents", [["Contracts", 2.1, "2026-09-09", 1], ["Slides", 1.8, "2026-11-19", 1]]],
]];

export const nodes = [];
(function add([name, content, date, isFolder], parent, depth) {
  const node = { id: nodes.length, name, parent, depth, date, children: [], folder: Array.isArray(content) || !!isFolder };
  nodes.push(node);
  if (Array.isArray(content)) {
    node.children = content.map((c) => add(c, node, depth + 1));
    node.children.sort((a, b) => b.size - a.size);
    node.size = node.children.reduce((sum, c) => sum + c.size, 0);
  } else {
    node.size = content;
  }
  return node;
})(raw, null, 0);

export const root = nodes[0];
export const find = (name) => nodes.find((n) => n.name === name);
