import { mount } from "svelte";
import "./parts/tokens.css";
import "./parts/base.css";
import FrontDoor from "./read/FrontDoor.svelte";

mount(FrontDoor, { target: document.body });
