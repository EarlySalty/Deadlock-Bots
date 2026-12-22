(function () {
  "use strict";

  var UNREACHABLE = "Der Server ist gerade nicht erreichbar. Bitte versuch es gleich noch einmal.";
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
      return response.json().then(function (answer) {
        return { ok: response.ok, status: response.status, body: answer };
      });
    });
  }

  function refused(result) {
    if (result.status === 401) {
      return "Dieser Anmeldelink ist ungültig, abgelaufen oder schon benutzt. Fordere einen neuen Link an.";
    }
    return result.body.message || UNREACHABLE;
  }

  function signIn(code) {
    show("Anmeldung läuft.", false, false);
    post("/agent-login/redeem", { code: code })
      .then(function (result) {
        if (result.ok && result.body.next) {
          window.location.replace(result.body.next);
          return;
        }
        show(refused(result), false, true);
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
          show("In diesem Browser läuft jetzt keine Agenten-Sitzung mehr.", false, true);
          return;
        }
        show(result.body.message || UNREACHABLE, true, true);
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
    show("Hier beendest du die Agenten-Sitzung in diesem Browser. Danach gilt wieder deine normale Anmeldung.", true, true);
  }

  finishButton.addEventListener("click", finish);
  window.addEventListener("hashchange", function () {
    if (window.location.hash) {
      start();
    }
  });
  start();
})();
