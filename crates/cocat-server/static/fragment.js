// A token in the URL fragment never reaches the server log or the history entry: move it
// into the form's hidden field, then clear the address bar. A form marked
// `data-submit-fragment` posts itself as soon as the token lands, because its page is only
// a step in the link's journey.
(function () {
  // The address in a reset link, or "": the claims are only read, the server checks them.
  function addressIn(token) {
    try {
      var payload = token.split(".")[1].replace(/-/g, "+").replace(/_/g, "/");
      var bytes = Uint8Array.from(atob(payload), function (c) { return c.charCodeAt(0); });
      return JSON.parse(new TextDecoder().decode(bytes)).email || "";
    } catch (error) {
      return "";
    }
  }

  // Naming the account lets a password manager save the new password under it, instead of
  // filling in the old one at the next sign-in.
  function showAccount(token) {
    var account = document.getElementById("account");
    var address = account && addressIn(token);
    if (!address) {
      return;
    }
    account.querySelector("input").value = address;
    account.hidden = false;
  }

  var field = document.querySelector('input[name="token"]');
  if (!field || !field.form) {
    return;
  }
  var token = window.location.hash.replace(/^#/, "");
  if (!token) {
    return;
  }
  field.value = token;
  showAccount(token);
  history.replaceState(null, "", window.location.pathname + window.location.search);
  if (field.form.hasAttribute("data-submit-fragment")) {
    field.form.requestSubmit();
  }
})();
