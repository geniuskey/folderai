import { render } from "preact";
import { errorText } from "./i18n";
import { asError, start } from "./store";
import "./styles.css";
import { Shell } from "./ui/Shell";

const root = document.getElementById("app")!;

start().then(
  () => render(<Shell />, root),
  (e) => {
    const { code, detail } = asError(e);
    root.textContent = `${errorText(code)} ${detail}`;
  },
);
