import { mount } from "svelte";
import "./parts/tokens.css";
import "./parts/base.css";
import Shell from "./shell/Shell.svelte";

mount(Shell, { target: document.body });
