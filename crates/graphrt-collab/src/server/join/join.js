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

  const SVG = "http://www.w3.org/2000/svg";
  const GOOGLE = [
    ["#4285F4", "M17.64 9.2c0-.64-.06-1.25-.16-1.84H9v3.48h4.84a4.14 4.14 0 0 1-1.8 2.72v2.26h2.92c1.7-1.57 2.68-3.88 2.68-6.62z"],
    ["#34A853", "M9 18c2.43 0 4.47-.8 5.96-2.18l-2.92-2.26c-.8.54-1.84.86-3.04.86-2.34 0-4.33-1.58-5.04-3.7H.96v2.33A9 9 0 0 0 9 18z"],
    ["#FBBC05", "M3.96 10.72A5.4 5.4 0 0 1 3.68 9c0-.6.1-1.18.28-1.72V4.95H.96A9 9 0 0 0 0 9c0 1.45.35 2.83.96 4.05l3-2.33z"],
    ["#EA4335", "M9 3.58c1.32 0 2.51.45 3.44 1.35l2.58-2.58A9 9 0 0 0 .96 4.95l3 2.33C4.67 5.16 6.66 3.58 9 3.58z"],
  ];

  function googleIcon() {
    const svg = document.createElementNS(SVG, "svg");
    svg.setAttribute("width", "18");
    svg.setAttribute("height", "18");
    svg.setAttribute("viewBox", "0 0 18 18");
    svg.setAttribute("aria-hidden", "true");
    for (const [fill, d] of GOOGLE) {
      const path = document.createElementNS(SVG, "path");
      path.setAttribute("fill", fill);
      path.setAttribute("d", d);
      svg.appendChild(path);
    }
    return svg;
  }

  function showInvite(name, role, email) {
    document.getElementById("invite-workspace").textContent = name;
    document.getElementById("invite-role").textContent = role;
    document.getElementById("invite").hidden = false;
    if (email) {
      document.getElementById("invite-email").textContent = email;
      document.getElementById("invite-email-row").hidden = false;
      document.getElementById("invite-note").hidden = false;
    }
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
    show("You were invited to join a team workspace. Check the details, then sign in to accept.");
    showInvite(workspace.name, preview.role, preview.email);
    const info = await (await fetch(api + "/v1/info")).json();
    const providers = (info.sign_in && info.sign_in.providers) || [];
    if (providers.length === 0) {
      document.getElementById("desktop").open = true;
      return;
    }
    for (const provider of providers) {
      const button = document.createElement("button");
      button.type = "button";
      if (/google/i.test(provider.id + " " + provider.name)) button.appendChild(googleIcon());
      button.appendChild(document.createTextNode("Join with " + provider.name));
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
    actions.querySelectorAll("button").forEach((button) => (button.disabled = true));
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

  const copy = document.getElementById("copy");
  if (navigator.clipboard && navigator.clipboard.writeText) {
    copy.hidden = false;
    copy.addEventListener("click", () => {
      navigator.clipboard.writeText(location.href).then(
        () => (copy.textContent = "Copied"),
        () => (copy.textContent = "Copy failed: select the address bar instead"),
      );
    });
  }

  const params = new URLSearchParams(location.search);
  const run = params.has("code") || params.has("error") ? finish(params) : start();
  run.catch((error) => fail(error.message));
})();
