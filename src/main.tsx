import { render } from "preact";
import { receiveDrops } from "./drag";
import { errorText } from "./i18n";
import { asError, start } from "./store";
import "./styles.css";
import { Shell } from "./ui/Shell";
import { receiveTabs } from "./ui/Tabs";

const root = document.getElementById("app")!;

// Other windows can hand over tabs as soon as this one has started.
receiveTabs().then(start).then(
  () => {
    render(<Shell />, root);
    void receiveDrops();
  },
  (e) => {
    const { code, detail } = asError(e);
    root.textContent = `${errorText(code)} ${detail}`;
  },
);
