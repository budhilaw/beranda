// Photo viewer. Without this script the links open the full image.
(function () {
  var links = Array.prototype.slice.call(document.querySelectorAll("a[data-lightbox]"));
  if (!links.length || typeof HTMLDialogElement === "undefined") return;

  var dialog = document.createElement("dialog");
  dialog.className = "lightbox";
  dialog.setAttribute("aria-label", "Photo viewer");

  function button(text) {
    var b = document.createElement("button");
    b.type = "button";
    b.textContent = text;
    return b;
  }
  var prev = button("Previous");
  var next = button("Next");
  var close = button("Close");
  var bar = document.createElement("div");
  bar.className = "lightbox-bar";
  var steps = document.createElement("div");
  steps.append(prev, next);
  bar.append(steps, close);
  var image = document.createElement("img");
  var caption = document.createElement("p");
  caption.setAttribute("aria-live", "polite");
  dialog.append(bar, image, caption);
  document.body.append(dialog);

  var index = 0;
  function show(i) {
    index = (i + links.length) % links.length;
    var link = links[index];
    var thumb = link.querySelector("img");
    image.src = link.href;
    image.alt = thumb ? thumb.alt : "";
    caption.textContent = link.dataset.caption || "";
  }

  links.forEach(function (link, i) {
    link.addEventListener("click", function (event) {
      if (event.metaKey || event.ctrlKey || event.shiftKey) return;
      event.preventDefault();
      show(i);
      dialog.showModal();
    });
  });
  if (links.length < 2) steps.hidden = true;
  prev.addEventListener("click", function () { show(index - 1); });
  next.addEventListener("click", function () { show(index + 1); });
  close.addEventListener("click", function () { dialog.close(); });
  dialog.addEventListener("click", function (event) {
    if (event.target === dialog) dialog.close();
  });
  dialog.addEventListener("keydown", function (event) {
    if (links.length < 2) return;
    if (event.key === "ArrowLeft") show(index - 1);
    if (event.key === "ArrowRight") show(index + 1);
  });
  dialog.addEventListener("close", function () { image.removeAttribute("src"); });
})();

// Dates arrive in the owner's time zone. Show them in the visitor's, with the exact 24-hour time on hover.
(function () {
  if (typeof Intl === "undefined" || !Intl.DateTimeFormat) return;
  var day = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "long", year: "numeric" });
  var exact = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "long", year: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23", timeZoneName: "short" });
  Array.prototype.forEach.call(document.querySelectorAll("time[datetime]"), function (el) {
    var when = new Date(el.getAttribute("datetime"));
    if (isNaN(when)) return;
    el.textContent = day.format(when);
    el.title = exact.format(when);
  });
})();
