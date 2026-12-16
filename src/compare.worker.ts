import { filteredChanges, type Rules } from "./compareRules";

self.onmessage = ({ data }: MessageEvent<{ texts: [string, string]; rules: Rules }>) => {
  self.postMessage(filteredChanges(data.texts, data.rules));
};
