// Cloudflare's script calls this once it has loaded. The check always sits on a pale panel, so it stays light in both themes.
window.berandaCheck = function () {
  document.querySelectorAll(".cf-turnstile").forEach(function (box) {
    window.turnstile.render(box, { sitekey: box.dataset.sitekey, theme: "light", size: "flexible" });
  });
};
