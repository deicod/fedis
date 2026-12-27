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
      if (id === "login" && field("decided")) field("decided").hidden = false;
    } finally {
      buttons.forEach(button => button.disabled = false);
    }
  };
}

action("send", "Check the address and the handoff, then try again.", async () => {
  if (!field("email").reportValidity() || !field("handoff").reportValidity()) throw new Error();
  await post({action: "mail", ...data()});
  field("verify").hidden = false;
  field("confirmation").value = "";
  field("confirmation").focus();
  statusLine.textContent = "If both are right, an email is on its way. Keep this window open. Only the newest code works.";
});

action("register", "No passkey was created. Request a new email. If the handoff is older than 15 minutes, ask your operator for a new one.", async () => {
  const {publicKey} = await post({action: "register", ...data(), confirmation: field("confirmation").value.trim()});
  const credential = await navigator.credentials.create({
    publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(publicKey),
  });
  await post({action: "finish", credential: credential.toJSON()});
  field("handoff").value = field("confirmation").value = "";
  field("setup").hidden = true;
  statusLine.textContent = "Passkey created. Sign in with it to continue.";
  field("login").focus();
});

action("login", "No passkey was used, or this one doesn't work here. Try again.", async () => {
  const {publicKey} = await post({action: "login"});
  const credential = await navigator.credentials.get({
    publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(publicKey),
  });
  await post({action: "finish", credential: credential.toJSON()});
  if (field("consent-login")) {
    location.replace(location.pathname);
    return;
  }
  field("setup").hidden = field("login").hidden = true;
  field("logout").hidden = field("audit").hidden = false;
  statusLine.textContent = "Signed in. Staff access needs a login of the last five minutes.";
});

action("inspect", "This appointment is unavailable. Check your permissions and sign in again.", async () => {
  if (!field("user").reportValidity()) throw new Error();
  const event = await post({user: field("user").value}, "/admin/appointment");
  field("result").textContent = JSON.stringify(event, null, 2);
  statusLine.textContent = "Latest staff appointment";
});

action("logout", "That didn't go through. Try again.", async () => {
  const response = await fetch("/logout", {
    method: "POST", headers: {"Content-Type": "application/x-www-form-urlencoded"},
    body: "csrf=" + await session(),
  });
  if (!response.ok) throw new Error();
  location.reload();
});

if (field("signup")) field("host").textContent = location.hostname;

action("signup-send", "That didn't go through. Check your email address and make sure that you're signed out.", async () => {
  if (!field("email").reportValidity()) throw new Error();
  await post({action: "signup_mail", email: field("email").value.trim().toLowerCase()});
  field("verify").hidden = false;
  field("confirmation").value = "";
  field("confirmation").focus();
  statusLine.textContent = "If this address is available, an email is on its way. Its code works for 15 minutes. Wait two minutes before you request another one.";
});

action("signup-register", "No account was created. Check the code, choose another username and try again.", async () => {
  if (!["email", "confirmation", "username"].every(id => field(id).reportValidity())) throw new Error();
  const {publicKey} = await post({
    action: "signup_register",
    email: field("email").value.trim().toLowerCase(),
    confirmation: field("confirmation").value.trim(),
    username: field("username").value,
  });
  const credential = await navigator.credentials.create({
    publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(publicKey),
  });
  await post({action: "finish", credential: credential.toJSON()});
  field("confirmation").value = field("email").value = "";
  field("setup").hidden = true;
  statusLine.textContent = "Your account is active. Go back to your app and sign in with your new passkey.";
  if (location.pathname.startsWith("/oauth/consent/")) {
    field("signup").id = "consent-login";
    field("login").hidden = false;
    field("login").focus();
    statusLine.textContent = "Your account is active. Sign in with your new passkey to see what the app wants. If that takes longer than five minutes, begin again in the app.";
  }
});
