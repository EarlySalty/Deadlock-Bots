(function () {
  "use strict";

  var UNREACHABLE = "Der Server ist gerade nicht erreichbar. Bitte versuch es gleich noch einmal.";
  var DEFAULT_ENDED = "In diesem Browser läuft jetzt keine Agenten-Sitzung mehr.";
  var FEATURE_OFF_INTRO =
    "Der Agentenzugang ist auf diesem Server nicht eingerichtet. Falls in diesem Browser noch eine Agenten-Sitzung aktiv ist, kannst du sie hier beenden.";
  var FINISH_INTRO =
    "Hier beendest du die Agenten-Sitzung in diesem Browser. Danach gilt wieder deine normale Anmeldung.";

  var root = document.querySelector("main");
  var status = document.getElementById("status");
  var finishButton = document.getElementById("finish");
  var homeLink = document.getElementById("home");

  function show(message, canFinish, canLeave) {
    status.textContent = message;
    finishButton.hidden = !canFinish;
    homeLink.hidden = !canLeave;
  }

  function post(path, body) {
    return fetch(path, {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body)
    }).then(function (response) {
      return response
        .json()
        .catch(function () {
          return {};
        })
        .then(function (answer) {
          return { ok: response.ok, status: response.status, body: answer || {} };
        });
    });
  }

  function signIn(code) {
    show("Anmeldung läuft.", false, false);
    post("/agent-login/redeem", { code: code })
      .then(function (result) {
        if (result.ok && result.body.next) {
          show("Anmeldung erfolgreich. Weiterleitung läuft.", false, false);
          window.location.replace(result.body.next);
          return;
        }
        var canFinish = result.body.error === "agent_access_off";
        show(result.body.message || UNREACHABLE, canFinish, true);
      })
      .catch(function () {
        show(UNREACHABLE, false, true);
      });
  }

  function finish() {
    finishButton.disabled = true;
    post("/agent-login/finish", {})
      .then(function (result) {
        if (result.ok) {
          show(result.body.message || DEFAULT_ENDED, false, true);
          return;
        }
        var cookieCleared = result.body.error === "agent_address_not_allowed";
        show(result.body.message || UNREACHABLE, !cookieCleared, true);
      })
      .catch(function () {
        show(UNREACHABLE, true, true);
      })
      .then(function () {
        finishButton.disabled = false;
      });
  }

  function start() {
    var code = window.location.hash.slice(1);
    window.history.replaceState(null, "", window.location.pathname);
    if (code) {
      signIn(code);
      return;
    }
    var enabled = !root || root.getAttribute("data-agent-access") !== "off";
    show(enabled ? FINISH_INTRO : FEATURE_OFF_INTRO, true, true);
  }

  finishButton.addEventListener("click", finish);
  window.addEventListener("hashchange", function () {
    if (window.location.hash) {
      start();
    }
  });
  start();
})();
