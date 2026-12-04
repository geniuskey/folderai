import { render } from "preact";
import { receiveDrops } from "./drag";
import { hideSplash, splashError, splashStep } from "./splash";
import { errorText } from "./i18n";
import { asError, start } from "./store";
import "./styles.css";
import { Shell } from "./ui/Shell";
import { receiveTabs } from "./ui/Tabs";

const root = document.getElementById("app")!;
splashStep("boot");

// Other windows can hand over tabs as soon as this one has started.
receiveTabs().then(start).then(
  () => {
    render(<Shell />, root);
    // After the first paint, so the splash never uncovers an empty window.
    requestAnimationFrame(() => requestAnimationFrame(hideSplash));
    void receiveDrops();
  },
  (e) => {
    const { code, detail } = asError(e);
    const text = `${errorText(code)} ${detail}`;
    if (!splashError(text)) root.textContent = text;
  },
);
