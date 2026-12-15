// A page holding an element marked `data-refresh="<seconds>"` reloads itself that often, to
// follow work the server does in the background. It waits while someone types or has a form
// open, so nothing they enter is lost.
(function () {
  var marked = document.querySelector("[data-refresh]");
  if (!marked) return;
  var seconds = Number(marked.getAttribute("data-refresh")) || 5;
  function busy() {
    var focused = document.activeElement;
    var typing = focused && /^(INPUT|TEXTAREA|SELECT)$/.test(focused.tagName);
    return typing || document.querySelector("details[open]") !== null;
  }
  setInterval(function () {
    if (!busy()) window.location.reload();
  }, seconds * 1000);
})();
