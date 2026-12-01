// Runs inside web pages that HrOS shows in its windows: tells HrOS the address and title,
// and opens "new tab" links as new HrOS Search windows.
(function () {
  if (window.top === window || window.parent !== window.top) return;
  var HROS = "http://127.0.0.1:7171";
  var last = "";
  function send() {
    var k = location.href + "\n" + document.title;
    if (k === last) return;
    last = k;
    try { parent.postMessage({ hrosView: 1, url: location.href, title: document.title }, HROS); } catch (e) {}
  }
  document.addEventListener("DOMContentLoaded", send);
  window.addEventListener("load", send);
  window.addEventListener("popstate", send);
  window.addEventListener("hashchange", send);
  setInterval(send, 1000);
  document.addEventListener("click", function (e) {
    var a = e.target && e.target.closest ? e.target.closest("a[target=_blank]") : null;
    if (!a || !a.href || !/^https?:/.test(a.href)) return;
    e.preventDefault();
    try { parent.postMessage({ hrosView: 1, open: a.href }, HROS); } catch (x) {}
  }, true);
})();
