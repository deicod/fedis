"use strict";
const field = id => document.getElementById(id);
const statusLine = field("status");
const data = () => ({
  email: field("email").value.trim().toLowerCase(),
  handoff: field("handoff").value.trim(),
});

async function session() {
  let response = await fetch("/session");
  if (response.status === 403) response = await fetch("/session");
  if (!response.ok) throw new Error();
  const page = new DOMParser().parseFromString(await response.text(), "text/html");
  return page.querySelector('input[name="csrf"]').value;
}

async function post(body, path = "/passkeys") {
  const response = await fetch(path, {
    method: "POST",
    headers: {"Content-Type": "application/json", "X-CSRF-Token": await session()},
    body: JSON.stringify(body),
  });
  if (!response.ok) throw new Error();
  if (response.status !== 204) return response.json();
}

function action(id, failure, run) {
  if (!field(id)) return;
  field(id).onclick = async () => {
    const buttons = document.querySelectorAll("button");
    buttons.forEach(button => button.disabled = true);
    if (field("result")) field("result").textContent = "";
    statusLine.textContent = "Working…";
    try {
      await run();
    } catch {
      statusLine.textContent = failure;
    } finally {
      buttons.forEach(button => button.disabled = false);
    }
  };
}

action("send", "Check the address and handoff, then try again.", async () => {
  if (!field("email").reportValidity() || !field("handoff").reportValidity()) throw new Error();
  await post({action: "mail", ...data()});
  field("verify").hidden = false;
  field("confirmation").value = "";
  field("confirmation").focus();
  statusLine.textContent = "If the details match, check your email. Keep this window open and use only the newest confirmation.";
});

action("register", "Registration failed. Request a new confirmation. If the handoff expired, ask your operator to reissue it.", async () => {
  const {publicKey} = await post({action: "register", ...data(), confirmation: field("confirmation").value.trim()});
  const credential = await navigator.credentials.create({
    publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(publicKey),
  });
  await post({action: "finish", credential: credential.toJSON()});
  field("handoff").value = field("confirmation").value = "";
  field("setup").hidden = true;
  statusLine.textContent = "Passkey created. Sign in to continue.";
  field("login").focus();
});

action("login", "Sign-in failed. Try again with your registered passkey.", async () => {
  const {publicKey} = await post({action: "login"});
  const credential = await navigator.credentials.get({
    publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(publicKey),
  });
  await post({action: "finish", credential: credential.toJSON()});
  if (field("consent-login")) {
    location.reload();
    return;
  }
  field("setup").hidden = field("login").hidden = true;
  field("logout").hidden = field("audit").hidden = false;
  statusLine.textContent = "Signed in. Staff access requires a recent login.";
});

action("inspect", "Appointment unavailable. Check your permissions and sign in again.", async () => {
  if (!field("user").reportValidity()) throw new Error();
  const event = await post({user: field("user").value}, "/admin/appointment");
  field("result").textContent = JSON.stringify(event, null, 2);
  statusLine.textContent = "Latest staff appointment";
});

action("logout", "Could not end the session. Try again.", async () => {
  const response = await fetch("/logout", {
    method: "POST", headers: {"Content-Type": "application/x-www-form-urlencoded"},
    body: "csrf=" + await session(),
  });
  if (!response.ok) throw new Error();
  location.reload();
});
