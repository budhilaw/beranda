// Loads Google Analytics for the id on this script tag. Visitors who ask not to be tracked are left alone.
(function () {
  var id = document.currentScript && document.currentScript.dataset.id;
  if (!id || navigator.doNotTrack === "1" || navigator.globalPrivacyControl) return;
  window.dataLayer = window.dataLayer || [];
  function gtag() {
    window.dataLayer.push(arguments);
  }
  gtag("consent", "default", { ad_storage: "denied", ad_user_data: "denied", ad_personalization: "denied" });
  gtag("js", new Date());
  // A GTM- id is a Google tag that carries its own configuration, and loads from a different address.
  var container = id.indexOf("GTM-") === 0;
  if (!container) gtag("config", id);
  var tag = document.createElement("script");
  tag.async = true;
  tag.src = "https://www.googletagmanager.com/" + (container ? "gtm.js" : "gtag/js") + "?id=" + encodeURIComponent(id);
  document.head.appendChild(tag);
})();
