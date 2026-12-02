// The invite page: preview the invite, sign in with an identity provider
// (PKCE, back to this page), redeem the invite as Desktop does, then sign the
// browser out again. The invite code stays in the URL fragment and in this
// tab's sessionStorage: it only leaves the browser in the body of the
// preview and redeem requests, never in a URL.
"use strict";

(function () {
  const root = document.getElementById("join");
  const api = root.dataset.api;
  const page = root.dataset.page;
  const KEY = "graphrt-join";
  const status = document.getElementById("status");
  const actions = document.getElementById("actions");
  const errorBox = document.getElementById("error");

  function show(text) {
    status.textContent = text;
  }

  function fail(text) {
    errorBox.textContent = text;
    errorBox.hidden = false;
  }

  function base64url(bytes) {
    let text = "";
    for (const byte of bytes) text += String.fromCharCode(byte);
    return btoa(text).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  }

  function randomText() {
    return base64url(crypto.getRandomValues(new Uint8Array(32)));
  }

  async function challengeOf(verifier) {
    const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier));
    return base64url(new Uint8Array(digest));
  }

  async function call(path, body, access) {
    const headers = { "content-type": "application/json" };
    if (access) headers.authorization = "Bearer " + access;
    const answer = await fetch(api + path, { method: "POST", headers, body: JSON.stringify(body) });
    const data = await answer.json().catch(() => ({}));
    if (!answer.ok) {
      const message = data && data.error && data.error.message;
      throw new Error(message || "the server answered " + answer.status);
    }
    return data;
  }

  function backButton(returnTo) {
    if (!returnTo) return;
    const link = document.createElement("a");
    link.className = "button";
    link.href = returnTo;
    link.textContent = "Back to the app";
    actions.appendChild(link);
  }

  async function signIn(invite, provider) {
    const verifier = randomText();
    const state = randomText();
    const saved = { invite, verifier, state, returnTo: root.dataset.returnTo || "" };
    sessionStorage.setItem(KEY, JSON.stringify(saved));
    const query = new URLSearchParams({
      redirect_uri: page,
      state,
      code_challenge: await challengeOf(verifier),
      code_challenge_method: "S256",
      device_name: "Invite page",
    });
    if (provider) query.set("provider", provider);
    location.assign(api + "/v1/auth/login?" + query.toString());
  }

  async function start() {
    const invite = decodeURIComponent(location.hash.slice(1)).trim();
    if (!invite) {
      show("This link has no invite code. Open the whole link you received.");
      return;
    }
    const preview = await call("/v1/invites/preview", { code: invite });
    const workspace = preview.workspace || {};
    let text = "You were invited to the workspace " + workspace.name + " as " + preview.role + ".";
    if (preview.email) text += " The invite is for " + preview.email + ": sign in with that address.";
    show(text);
    const info = await (await fetch(api + "/v1/info")).json();
    const providers = (info.sign_in && info.sign_in.providers) || [];
    if (providers.length === 0) {
      document.getElementById("desktop").open = true;
      return;
    }
    for (const provider of providers) {
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = "Join with " + provider.name;
      button.addEventListener("click", () => {
        signIn(invite, provider.id).catch((error) => fail(error.message));
      });
      actions.appendChild(button);
    }
  }

  async function finish(params) {
    // Drop the one time sign in code from the address bar and the history.
    history.replaceState(null, "", location.pathname);
    let saved = null;
    try {
      saved = JSON.parse(sessionStorage.getItem(KEY) || "null");
    } catch (_) {
      saved = null;
    }
    sessionStorage.removeItem(KEY);
    if (!saved || saved.state !== params.get("state")) {
      show("This sign in is not from this page. Open the invite link again.");
      return;
    }
    if (params.get("error")) {
      show("The sign in did not finish.");
      fail(params.get("error_description") || params.get("error"));
      location.hash = saved.invite;
      return;
    }
    show("Joining...");
    const tokens = await call("/v1/auth/token", {
      grant_type: "authorization_code",
      code: params.get("code"),
      code_verifier: saved.verifier,
      redirect_uri: page,
    });
    try {
      const joined = await call("/v1/invites/redeem", { code: saved.invite, device: "Invite page" }, tokens.access_token);
      show("You joined " + joined.workspace.name + " as " + joined.role + ". Open it in the app.");
      backButton(saved.returnTo);
    } finally {
      // The page keeps no sign in: the app signs in on its own.
      await call("/v1/auth/logout", { refresh_token: tokens.refresh_token }).catch(() => undefined);
    }
  }

  const params = new URLSearchParams(location.search);
  const run = params.has("code") || params.has("error") ? finish(params) : start();
  run.catch((error) => fail(error.message));
})();
