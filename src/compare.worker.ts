import { compareTexts, type Rules } from "./compareRules";
import { merge3, type Sources } from "./threeWay";

self.onmessage = ({ data }: MessageEvent<{ texts: [string, string]; rules: Rules } | { merge: Sources }>) => {
  self.postMessage("merge" in data ? merge3(data.merge) : compareTexts(data.texts, data.rules));
};
