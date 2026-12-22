(function () {
  "use strict";

  var status = document.getElementById("status");

  function show(message) {
    status.textContent = message;
  }

  function signIn() {
    var code = window.location.hash.slice(1);
    window.history.replaceState(null, "", window.location.pathname);
    if (!code) {
      show("Dieser Aufruf enthält keinen Anmeldelink.");
      return;
    }
    show("Anmeldung läuft.");
    fetch("/agent-login/redeem", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ code: code })
    })
      .then(function (response) {
        return response.json().then(function (body) {
          if (response.ok && body.next) {
            window.location.replace(body.next);
            return;
          }
          show(body.message || "Die Anmeldung ist fehlgeschlagen.");
        });
      })
      .catch(function () {
        show("Die Anmeldung ist fehlgeschlagen.");
      });
  }

  window.addEventListener("hashchange", function () {
    if (window.location.hash) {
      signIn();
    }
  });
  signIn();
})();
