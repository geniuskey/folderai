import { compareTexts, type Rules } from "./compareRules";

self.onmessage = ({ data }: MessageEvent<{ texts: [string, string]; rules: Rules }>) => {
  self.postMessage(compareTexts(data.texts, data.rules));
};
