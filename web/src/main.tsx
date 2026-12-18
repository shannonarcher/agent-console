// Styles carried over unchanged from the vanilla app.
import "./themes.css";
import "./style.css";
import "./previews";
import { render } from "solid-js/web";
import { App } from "./App";
import { connect, restoreAfterReload } from "./store";

render(() => <App />, document.body);
restoreAfterReload();
connect();
