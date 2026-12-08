(function () {
  function el(tag, props, children) {
    var node = document.createElement(tag);
    Object.assign(node, props || {});
    (children || []).forEach(function (child) { node.append(child); });
    return node;
  }

  document.addEventListener("submit", function (event) {
    var message = (event.submitter && event.submitter.dataset.confirm) || event.target.dataset.confirm;
    if (message && !window.confirm(message)) event.preventDefault();
  });

  var railToggle = document.querySelector("[data-rail-toggle]");
  if (railToggle) {
    var root = document.documentElement;
    var railLabel = railToggle.querySelector("[data-rail-label]");
    var showRail = function () {
      var hidden = root.dataset.rail === "hidden";
      railToggle.setAttribute("aria-expanded", String(!hidden));
      railLabel.textContent = hidden ? "Show the menu" : "Hide the menu";
      railToggle.title = railLabel.textContent;
    };
    railToggle.hidden = false;
    showRail();
    railToggle.addEventListener("click", function () {
      if (root.dataset.rail === "hidden") delete root.dataset.rail;
      else root.dataset.rail = "hidden";
      try { localStorage.setItem("rail", root.dataset.rail || "shown"); } catch (e) {}
      showRail();
    });
  }

  var more = document.querySelector("details.more");
  if (more) {
    document.addEventListener("click", function (event) {
      if (more.open && !more.contains(event.target)) more.open = false;
    });
    document.addEventListener("keydown", function (event) {
      if (event.key === "Escape" && more.open) {
        more.open = false;
        more.querySelector("summary").focus();
      }
    });
  }

  document.querySelectorAll("form[data-upload]").forEach(function (form) {
    var status = form.querySelector("[data-upload-status]");
    var submit = form.querySelector("button[type=submit]");
    form.addEventListener("submit", function (event) {
      event.preventDefault();
      var request = new XMLHttpRequest();
      request.open("POST", form.action);
      request.setRequestHeader("Accept", "application/json");
      request.upload.addEventListener("progress", function (e) {
        if (e.lengthComputable) status.textContent = "Uploading: " + Math.round((e.loaded / e.total) * 100) + "%";
      });
      request.upload.addEventListener("load", function () { status.textContent = "Uploaded. Resizing photos…"; });
      request.addEventListener("load", function () {
        if (request.status >= 200 && request.status < 300) {
          window.location.href = form.dataset.next;
          return;
        }
        var detail = "The upload failed. Check the file and try again.";
        try { detail = JSON.parse(request.responseText).error || detail; } catch (e) {}
        status.textContent = detail;
        submit.disabled = false;
      });
      request.addEventListener("error", function () {
        status.textContent = "The connection dropped before the upload finished. Try again.";
        submit.disabled = false;
      });
      submit.disabled = true;
      status.textContent = "Uploading…";
      request.send(new FormData(form));
    });
  });

  var picker = document.getElementById("picker");
  var pick = null;
  if (picker) {
    var grid = picker.querySelector("[data-picker-grid]");
    var done = picker.querySelector("[data-picker-done]");
    var fileInput = picker.querySelector("#picker-file");
    var pickerStatus = picker.querySelector("[data-picker-status]");
    var options = { multiple: false, imagesOnly: false };
    var resolve = null;
    var chosen = [];

    function tile(item) {
      var visual = item.kind === "video"
        ? el("span", { className: "picker-video", textContent: "Video: " + item.name })
        : el("img", { src: item.thumb, alt: item.alt || item.name, loading: "lazy", width: 160, height: 160 });
      var button = el("button", { type: "button" }, [visual]);
      button.setAttribute("aria-pressed", "false");
      button.addEventListener("click", function () {
        if (!options.multiple) {
          finish([item]);
          return;
        }
        var at = chosen.indexOf(item);
        if (at === -1) chosen.push(item); else chosen.splice(at, 1);
        button.setAttribute("aria-pressed", String(at === -1));
      });
      return el("li", {}, [button]);
    }

    function fill(items) {
      grid.replaceChildren();
      var usable = items.filter(function (item) { return !options.imagesOnly || item.kind === "image"; });
      if (!usable.length) {
        grid.append(el("li", { className: "picker-empty", textContent: "Nothing here yet. Upload a file above to use it." }));
      }
      usable.forEach(function (item) { grid.append(tile(item)); });
    }

    function load() {
      pickerStatus.textContent = "Loading your media…";
      return fetch("/admin/media.json", { headers: { Accept: "application/json" } })
        .then(function (response) {
          if (!response.ok) throw new Error();
          return response.json();
        })
        .then(function (items) {
          pickerStatus.textContent = "";
          fill(items);
        })
        .catch(function () {
          grid.replaceChildren();
          pickerStatus.textContent = "Couldn't load your media. Close this and try again.";
        });
    }

    function finish(items) {
      var callback = resolve;
      resolve = null;
      picker.close();
      if (callback && items.length) callback(items);
    }

    pick = function (opts, callback) {
      options = opts;
      resolve = callback;
      chosen = [];
      done.hidden = !opts.multiple;
      var videos = !opts.imagesOnly && document.body.hasAttribute("data-video-uploads");
      fileInput.accept = "image/jpeg,image/png,image/webp" + (videos ? ",video/mp4,video/webm" : "");
      picker.showModal();
      load();
    };

    done.addEventListener("click", function () { finish(chosen); });
    picker.querySelector("[data-picker-close]").addEventListener("click", function () { picker.close(); });
    picker.addEventListener("click", function (event) { if (event.target === picker) picker.close(); });

    fileInput.addEventListener("change", function () {
      if (!fileInput.files.length) return;
      var body = new FormData();
      Array.prototype.forEach.call(fileInput.files, function (file) { body.append("file", file); });
      pickerStatus.textContent = "Uploading…";
      fetch("/admin/media", { method: "POST", body: body, headers: { Accept: "application/json" } })
        .then(function (response) {
          return response.json().then(function (data) {
            if (!response.ok) throw new Error(data.error || "The upload failed. Check the file and try again.");
            return data;
          });
        })
        .then(function (items) {
          fileInput.value = "";
          if (!options.multiple && items.length === 1) return finish(items);
          return load();
        })
        .catch(function (error) { pickerStatus.textContent = error.message; });
    });
  }

  document.querySelectorAll("[data-thumb]").forEach(function (box) {
    var input = box.querySelector("[data-thumb-id]");
    var preview = box.querySelector("[data-thumb-preview]");
    var clear = box.querySelector("[data-thumb-clear]");
    box.querySelector("[data-thumb-choose]").addEventListener("click", function () {
      pick({ multiple: false, imagesOnly: true }, function (items) {
        input.value = items[0].id;
        preview.replaceChildren(el("img", { src: items[0].thumb, alt: "" }));
        clear.hidden = false;
      });
    });
    clear.addEventListener("click", function () {
      input.value = "";
      preview.replaceChildren(el("p", { className: "hint", textContent: "Nothing chosen." }));
      clear.hidden = true;
    });
  });

  document.querySelectorAll("[data-attached]").forEach(function (box) {
    var input = box.querySelector("[data-attached-ids]");
    var list = box.querySelector("[data-attached-list]");

    function sync() {
      input.value = Array.prototype.map.call(list.children, function (li) { return li.dataset.id; }).join(",");
    }
    function row(item) {
      var visual = item.kind === "video"
        ? el("span", { className: "chip", textContent: "Video" })
        : el("img", { src: item.thumb, alt: "" });
      function control(text, attr) {
        var b = el("button", { type: "button", textContent: text });
        b.setAttribute(attr, "");
        b.setAttribute("aria-label", text + " " + item.name);
        return b;
      }
      var buttons = el("span", { className: "row-buttons" }, [control("Up", "data-up"), control("Down", "data-down"), control("Remove", "data-drop")]);
      var li = el("li", {}, [visual, el("span", { className: "attached-name", textContent: item.name }), buttons]);
      li.dataset.id = item.id;
      return li;
    }
    list.addEventListener("click", function (event) {
      var button = event.target.closest("button");
      if (!button) return;
      var li = button.closest("li");
      if (button.hasAttribute("data-up") && li.previousElementSibling) li.previousElementSibling.before(li);
      if (button.hasAttribute("data-down") && li.nextElementSibling) li.nextElementSibling.after(li);
      if (button.hasAttribute("data-drop")) li.remove();
      else button.focus();
      sync();
    });
    box.querySelector("[data-attached-add]").addEventListener("click", function () {
      pick({ multiple: true, imagesOnly: false }, function (items) {
        items.forEach(function (item) {
          if (!list.querySelector('[data-id="' + item.id + '"]')) list.append(row(item));
        });
        sync();
      });
    });
  });

  document.querySelectorAll("[data-gallery-add]").forEach(function (form) {
    var button = form.querySelector("[data-gallery-pick]");
    button.hidden = false;
    button.addEventListener("click", function () {
      pick({ multiple: true, imagesOnly: true }, function (items) {
        form.elements.media_ids.value = items.map(function (item) { return item.id; }).join(",");
        form.submit();
      });
    });
  });

  // The publish button says what it will do: a future date means the post waits.
  var whenInput = document.getElementById("p-when");
  var publishButton = document.querySelector("[data-publish]");
  if (whenInput && publishButton) {
    var relabel = function () {
      var at = whenInput.value ? new Date(whenInput.value).getTime() : 0;
      publishButton.textContent = at > Date.now() + 60000 ? "Schedule" : "Publish";
    };
    whenInput.addEventListener("input", relabel);
    whenInput.addEventListener("change", relabel);
    relabel();
  }

  // While a backup runs, ask every three seconds and reload once it has finished.
  if (document.querySelector("[data-backup-running]")) {
    var poll = window.setInterval(function () {
      fetch("/admin/backup/status", { headers: { Accept: "application/json" }, credentials: "same-origin" })
        .then(function (res) { return res.ok ? res.json() : { busy: true }; })
        .then(function (state) {
          if (!state.busy) {
            window.clearInterval(poll);
            window.location.assign("/admin/settings?tab=backup");
          }
        })
        .catch(function () {});
    }, 3000);
  }

  // A calendar that opens inside the form in place of the browser's own date picker.
  // The original field stays in the form as the value that is submitted.
  document.querySelectorAll('input[type="datetime-local"]').forEach(function (input) {
    var MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    var parsed = /^(\d{4})-(\d\d)-(\d\d)T(\d\d):(\d\d)/.exec(input.value);
    var value = parsed ? { y: +parsed[1], m: parsed[2] - 1, d: +parsed[3], h: +parsed[4], min: +parsed[5] } : null;
    var now = new Date();
    var view = value ? { y: value.y, m: value.m } : { y: now.getFullYear(), m: now.getMonth() };

    function pad(n) { return (n < 10 ? "0" : "") + n; }
    function arrow(text, turn) {
      var button = el("button", { type: "button", className: "when-nav " + turn });
      button.setAttribute("aria-label", text);
      button.innerHTML = '<svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true"><use href="' + input.dataset.icons + '#e-down"></use></svg>';
      return button;
    }

    var label = el("span");
    var trigger = el("button", { type: "button", className: "when-button" }, [label]);
    trigger.setAttribute("aria-expanded", "false");
    var title = el("p", { className: "when-title" });
    title.setAttribute("aria-live", "polite");
    var prev = arrow("Previous month", "back");
    var next = arrow("Next month", "forward");
    var grid = el("div", { className: "when-grid" });
    var hour = el("input", { className: "input", inputMode: "numeric", maxLength: 2 });
    var minute = el("input", { className: "input", inputMode: "numeric", maxLength: 2 });
    hour.setAttribute("aria-label", "Hour, 0 to 23");
    minute.setAttribute("aria-label", "Minute");
    var clear = el("button", { type: "button", className: "when-link", textContent: "Clear" });
    var done = el("button", { type: "button", className: "when-link", textContent: "Done" });
    var panel = el("div", { className: "when-panel", hidden: true }, [
      el("div", { className: "when-head" }, [prev, title, next]),
      grid,
      el("div", { className: "when-time" }, [el("span", { textContent: "Time" }), hour, el("span", { textContent: ":" }), minute]),
      el("div", { className: "when-foot" }, [clear, done]),
    ]);

    function commit() {
      input.value = value ? value.y + "-" + pad(value.m + 1) + "-" + pad(value.d) + "T" + pad(value.h) + ":" + pad(value.min) : "";
      label.textContent = value
        ? value.d + " " + MONTHS[value.m] + " " + value.y + ", " + pad(value.h) + ":" + pad(value.min)
        : "The moment you publish";
      hour.value = value ? pad(value.h) : "";
      minute.value = value ? pad(value.min) : "";
      input.dispatchEvent(new Event("change", { bubbles: true }));
    }

    function draw(focusDay) {
      title.textContent = MONTHS[view.m] + " " + view.y;
      grid.replaceChildren();
      ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"].forEach(function (name) {
        grid.append(el("span", { className: "when-day-name", textContent: name }));
      });
      var lead = (new Date(view.y, view.m, 1).getDay() + 6) % 7;
      for (var blank = 0; blank < lead; blank++) grid.append(el("span"));
      var count = new Date(view.y, view.m + 1, 0).getDate();
      for (var day = 1; day <= count; day++) {
        var button = el("button", { type: "button", textContent: String(day) });
        button.dataset.day = day;
        button.setAttribute("aria-label", day + " " + MONTHS[view.m] + " " + view.y);
        var chosen = !!value && value.y === view.y && value.m === view.m && value.d === day;
        button.setAttribute("aria-pressed", String(chosen));
        if (now.getFullYear() === view.y && now.getMonth() === view.m && now.getDate() === day) button.setAttribute("aria-current", "date");
        grid.append(button);
        if (focusDay === day) button.focus();
      }
    }

    function turn(by, focusDay) {
      var moved = new Date(view.y, view.m + by, 1);
      view = { y: moved.getFullYear(), m: moved.getMonth() };
      draw(focusDay === "last" ? new Date(view.y, view.m + 1, 0).getDate() : focusDay);
    }

    function setTime() {
      var h = Math.min(23, Math.max(0, parseInt(hour.value, 10) || 0));
      var min = Math.min(59, Math.max(0, parseInt(minute.value, 10) || 0));
      if (!value) value = { y: now.getFullYear(), m: now.getMonth(), d: now.getDate(), h: h, min: min };
      value.h = h;
      value.min = min;
      commit();
      draw();
    }

    trigger.addEventListener("click", function () {
      panel.hidden = !panel.hidden;
      trigger.setAttribute("aria-expanded", String(!panel.hidden));
      if (!panel.hidden) {
        if (value) view = { y: value.y, m: value.m };
        draw();
      }
    });
    prev.addEventListener("click", function () { turn(-1); });
    next.addEventListener("click", function () { turn(1); });
    grid.addEventListener("click", function (event) {
      var button = event.target.closest("button");
      if (!button) return;
      var day = Number(button.dataset.day);
      value = { y: view.y, m: view.m, d: day, h: value ? value.h : 9, min: value ? value.min : 0 };
      commit();
      draw(day);
    });
    grid.addEventListener("keydown", function (event) {
      var step = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 }[event.key];
      var from = Number(event.target.dataset.day);
      if (!step || !from) return;
      event.preventDefault();
      var target = new Date(view.y, view.m, from + step);
      if (target.getMonth() === view.m) grid.querySelector('[data-day="' + target.getDate() + '"]').focus();
      else turn(step < 0 ? -1 : 1, target.getDate());
    });
    hour.addEventListener("change", setTime);
    minute.addEventListener("change", setTime);
    clear.addEventListener("click", function () {
      value = null;
      commit();
      draw();
    });
    done.addEventListener("click", function () {
      panel.hidden = true;
      trigger.setAttribute("aria-expanded", "false");
      trigger.focus();
    });

    input.type = "hidden";
    input.after(trigger, panel);
    var name = document.querySelector('label[for="' + input.id + '"]');
    if (name) {
      name.id = input.id + "-label";
      name.removeAttribute("for");
      label.id = input.id + "-text";
      trigger.setAttribute("aria-labelledby", name.id + " " + label.id);
    }
    commit();
  });

  function toBytes(text) {
    var raw = atob(text.replace(/-/g, "+").replace(/_/g, "/"));
    return Uint8Array.from(raw, function (ch) { return ch.charCodeAt(0); });
  }

  function toText(buffer) {
    var raw = "";
    new Uint8Array(buffer).forEach(function (b) { raw += String.fromCharCode(b); });
    return btoa(raw).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  }

  function ask(path, body) {
    return fetch(path, {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json" },
      credentials: "same-origin",
      body: JSON.stringify(body)
    }).then(function (res) {
      return res.json().catch(function () { return {}; }).then(function (data) {
        if (!res.ok) throw new Error(data.error || "That didn't work. Try again.");
        return data;
      });
    });
  }

  // The browser throws NotAllowedError both when the person cancels and when it times out.
  function passkeyProblem(err) {
    if (err && err.name === "NotAllowedError") return "Nothing was confirmed on this device. Try again when you're ready.";
    if (err && err.name === "InvalidStateError") return "This device already has a passkey for this account.";
    return (err && err.message) || "That didn't work. Try again.";
  }

  var canPasskey = !!(window.PublicKeyCredential && navigator.credentials);

  var signin = document.querySelector("[data-passkey-login]");
  if (signin && canPasskey) {
    var signinButton = signin.querySelector("button");
    var signinStatus = signin.querySelector("[data-passkey-status]");
    signin.hidden = false;
    signinButton.addEventListener("click", function () {
      signinButton.disabled = true;
      signinStatus.textContent = "Waiting for your device…";
      ask("/admin/passkey/login/options", {})
        .then(function (o) {
          return navigator.credentials.get({
            publicKey: { challenge: toBytes(o.challenge), rpId: o.rpId, userVerification: o.userVerification, timeout: o.timeout }
          });
        })
        .then(function (made) {
          return ask("/admin/passkey/login", {
            id: made.id,
            clientDataJSON: toText(made.response.clientDataJSON),
            authenticatorData: toText(made.response.authenticatorData),
            signature: toText(made.response.signature)
          });
        })
        .then(function (done) { location.assign(done.to); })
        .catch(function (err) {
          signinStatus.textContent = passkeyProblem(err);
          signinButton.disabled = false;
        });
    });
  }

  var adding = document.querySelector("[data-passkey-add]");
  if (adding && canPasskey) {
    var addButton = adding.querySelector("button");
    var addError = adding.querySelector("[data-passkey-error]");
    adding.hidden = false;
    document.querySelector("[data-passkey-unsupported]").hidden = true;
    adding.addEventListener("submit", function (event) {
      event.preventDefault();
      addButton.disabled = true;
      addError.hidden = true;
      var code = adding.elements.code;
      ask("/admin/passkey/register/options", { password: adding.elements.password.value, code: code ? code.value : "" })
        .then(function (o) {
          o.challenge = toBytes(o.challenge);
          o.user.id = toBytes(o.user.id);
          o.excludeCredentials.forEach(function (c) { c.id = toBytes(c.id); });
          return navigator.credentials.create({ publicKey: o });
        })
        .then(function (made) {
          if (!made.response.getAuthenticatorData) throw new Error("This browser is too old to add a passkey here.");
          return ask("/admin/passkey/register", {
            name: adding.elements.name.value,
            clientDataJSON: toText(made.response.clientDataJSON),
            authenticatorData: toText(made.response.getAuthenticatorData())
          });
        })
        .then(function (done) { location.assign(done.to); })
        .catch(function (err) {
          addError.textContent = passkeyProblem(err);
          addError.hidden = false;
          addButton.disabled = false;
        });
    });
  }

  var editor = document.querySelector("[data-editor]");
  if (!editor) return;
  var body = editor.querySelector("[data-body]");
  var slug = editor.querySelector("[data-slug]");
  var title = editor.querySelector("[data-slug-source]");

  if (title && slug) {
    var touched = slug.value !== "";
    slug.addEventListener("input", function () { touched = true; });
    title.addEventListener("input", function () {
      if (touched) return;
      slug.value = title.value.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 80);
    });
  }

  var rich = editor.querySelector("[data-rich]");
  var modes = editor.querySelector("[data-modes]");
  var lastPre = null;

  // A listbox opened from a toolbar button. Placed with fixed coordinates so the
  // toolbar can scroll sideways on a phone without clipping it.
  function menu(root, onPick) {
    var button = root.querySelector(".menu-button");
    var list = root.querySelector(".menu-list");
    var label = root.querySelector("[data-menu-label]");
    var options = Array.prototype.slice.call(list.querySelectorAll("button"));
    var api = {
      root: root,
      value: "",
      set: function (value) {
        api.value = value;
        options.forEach(function (option) {
          var on = option.dataset.value === value;
          option.setAttribute("aria-selected", String(on));
          if (on) label.textContent = option.textContent;
        });
      },
    };
    function close(refocus) {
      if (list.hidden) return;
      list.hidden = true;
      button.setAttribute("aria-expanded", "false");
      if (refocus) button.focus();
    }
    function open() {
      list.hidden = false;
      var box = button.getBoundingClientRect();
      list.style.left = Math.max(8, Math.min(box.left, window.innerWidth - list.offsetWidth - 8)) + "px";
      list.style.top = box.bottom + 4 + "px";
      button.setAttribute("aria-expanded", "true");
      (list.querySelector('[aria-selected="true"]') || options[0]).focus();
    }
    button.addEventListener("click", function () {
      if (list.hidden) open(); else close(true);
    });
    list.addEventListener("click", function (event) {
      var option = event.target.closest("button");
      if (!option) return;
      close(false);
      api.set(option.dataset.value);
      onPick(option.dataset.value);
    });
    list.addEventListener("keydown", function (event) {
      var at = options.indexOf(document.activeElement);
      if (event.key === "ArrowDown") options[Math.min(options.length - 1, at + 1)].focus();
      else if (event.key === "ArrowUp") options[Math.max(0, at - 1)].focus();
      else if (event.key === "Home") options[0].focus();
      else if (event.key === "End") options[options.length - 1].focus();
      else if (event.key === "Escape") close(true);
      else if (event.key === "Tab") close(false);
      else return;
      if (event.key !== "Tab") event.preventDefault();
    });
    document.addEventListener("click", function (event) {
      if (!root.contains(event.target)) close(false);
    });
    window.addEventListener("resize", function () { close(false); });
    window.addEventListener("scroll", function (event) {
      if (event.target !== list) close(false);
    }, true);
    return api;
  }

  var format = menu(editor.querySelector('[data-menu="format"]'), function (kind) {
    if (richMode) {
      setFormat(kind);
      return;
    }
    format.set("p");
    if (kind === "pre") {
      replaceSelection(function (selected) {
        return { text: "```\n" + (selected || "code") + "\n```", select: [4, 4 + (selected || "code").length] };
      });
    } else if (kind !== "p") {
      var marker = kind === "h2" ? "## " : "### ";
      replaceSelection(function (selected) { return { text: marker + (selected || "Heading") }; });
    }
  });
  var language = menu(editor.querySelector('[data-menu="lang"]'), function (lang) {
    restore();
    var block = closest("pre");
    if (!block) return;
    block.dataset.lang = lang;
    dirty = true;
    colour(block).then(function () { caretTo(block, true); });
  });
  var words = editor.querySelector("[data-words]");
  var hintRich = editor.querySelector("[data-hint-rich]");
  var hintMd = editor.querySelector("[data-hint-md]");
  var toolbar = editor.querySelector(".toolbar");
  var richMode = false;
  var dirty = false;
  var savedRange = null;

  // Rich editor to Markdown. The textarea stays the field that is submitted.
  var RAW_BLOCK = /^(VIDEO|AUDIO|IFRAME|FIGURE|DETAILS|DL|SECTION|ASIDE|FORM|OBJECT|EMBED|PICTURE|CANVAS|SVG)$/i;
  var KEEP_INLINE = /^(KBD|SUB|SUP|MARK|ABBR|U|SMALL|CITE|Q|VAR|SAMP)$/;
  var BLOCK = /^(P|DIV|H[1-6]|BLOCKQUOTE|UL|OL|PRE|HR|TABLE)$/;

  function rawHtml(node) {
    var copy = node.cloneNode(true);
    copy.removeAttribute("contenteditable");
    return copy.outerHTML.replace(/ (controls|loop|muted|autoplay|playsinline|allowfullscreen)=""/g, " $1");
  }

  function escapeText(text) {
    return text
      .replace(/\u200B/g, "")
      .replace(/[\s\u00A0]+/g, " ")
      .replace(/\\/g, "\\\\")
      .replace(/([*`\[\]<])/g, "\\$1")
      .replace(/~~/g, "\\~~")
      .replace(/&(?=#?\w+;)/g, "&amp;")
      .replace(/_/g, function (mark, at, all) {
        var inWord = /[A-Za-z0-9]/.test(all.charAt(at - 1)) && /[A-Za-z0-9]/.test(all.charAt(at + 1));
        return inWord ? "_" : "\\_";
      });
  }

  function wrapMark(mark, inner) {
    var parts = /^(\s*)([\s\S]*?)(\s*)$/.exec(inner);
    return parts[2] ? parts[1] + mark + parts[2] + mark + parts[3] : inner;
  }

  function codeText(node) {
    var out = "";
    node.childNodes.forEach(function (child) {
      if (child.nodeType === 3) out += child.nodeValue;
      else if (child.nodeName === "BR") out += "\n";
      else if (child.nodeType === 1) out += codeText(child);
    });
    return out.replace(/\u200B/g, "");
  }

  function fence(text, base) {
    var longest = (text.match(/`+/g) || []).reduce(function (max, run) { return Math.max(max, run.length); }, 0);
    return "`".repeat(Math.max(base, longest + 1));
  }

  function inlineOf(node) {
    var out = "";
    node.childNodes.forEach(function (child) { out += inline(child); });
    return out;
  }

  function inline(node) {
    if (node.nodeType === 3) return escapeText(node.nodeValue);
    if (node.nodeType !== 1) return "";
    var tag = node.nodeName.toUpperCase();
    if (tag === "BR") return "\\\n";
    if (tag === "STRONG" || tag === "B") return wrapMark("**", inlineOf(node));
    if (tag === "EM" || tag === "I") return wrapMark("*", inlineOf(node));
    if (tag === "DEL" || tag === "S" || tag === "STRIKE") return wrapMark("~~", inlineOf(node));
    if (tag === "CODE") {
      var code = codeText(node);
      if (!code.trim()) return code;
      var ticks = fence(code, 1);
      var pad = /^`|`$/.test(code) ? " " : "";
      return ticks + pad + code + pad + ticks;
    }
    if (tag === "A") {
      var href = node.getAttribute("href");
      var label = inlineOf(node);
      if (!href || !label.trim()) return label;
      if (/[\s()]/.test(href)) href = "<" + href + ">";
      var title = node.getAttribute("title");
      return "[" + label + "](" + href + (title ? ' "' + title.replace(/\\/g, "\\\\").replace(/"/g, '\\"') + '"' : "") + ")";
    }
    if (tag === "IMG") {
      var src = node.getAttribute("src") || "";
      if (/[\s()]/.test(src)) src = "<" + src + ">";
      var alt = (node.getAttribute("alt") || "").replace(/([\\\[\]])/g, "\\$1");
      return "![" + alt + "](" + src + ")";
    }
    if (tag === "SUP" && node.classList.contains("footnote-reference")) return "[^" + node.textContent.trim() + "]";
    if (RAW_BLOCK.test(tag)) return rawHtml(node);
    if (KEEP_INLINE.test(tag)) {
      var name = tag.toLowerCase();
      return "<" + name + ">" + inlineOf(node) + "</" + name + ">";
    }
    return inlineOf(node);
  }

  function paragraph(text) {
    return text
      .replace(/(\\\n)+$/, "")
      .split("\n")
      .map(function (line) {
        return line
          .replace(/^ +/, "")
          .replace(/^(\d+)([.)])(?= |$)/, "$1\\$2")
          .replace(/^(#{1,6}(?: |$)|>|[-+](?: |$)|[-=]{3,}\s*$)/, "\\$1");
      })
      .join("\n")
      .trim();
  }

  function indent(text, pad) {
    return text.split("\n").map(function (line, at) { return at && line ? pad + line : line; }).join("\n");
  }

  function listOf(node) {
    var ordered = node.nodeName.toUpperCase() === "OL";
    var number = parseInt(node.getAttribute("start"), 10) || 1;
    var items = Array.prototype.filter.call(node.children, function (child) { return child.nodeName.toUpperCase() === "LI"; });
    var loose = items.some(function (li) { return li.querySelector(":scope > p"); });
    return items
      .map(function (li) {
        var marker = ordered ? number++ + ". " : "- ";
        var content = blocksOf(li).join(loose ? "\n\n" : "\n");
        return marker + indent(content, " ".repeat(marker.length));
      })
      .join(loose ? "\n\n" : "\n");
  }

  // A pipe that already has a backslash of its own is left alone.
  function escapePipe(run) {
    return run.length % 2 ? run.slice(0, -1) + "\\|" : run;
  }

  function tableOf(node) {
    var rows = Array.prototype.map.call(node.querySelectorAll("tr"), function (tr) {
      return Array.prototype.map.call(tr.children, function (cell) {
        return inlineOf(cell).replace(/\\\n/g, " ").replace(/\\*\|/g, escapePipe).trim() || " ";
      });
    });
    if (!rows.length) return "";
    var head = node.querySelector("tr");
    var rule = Array.prototype.map.call(head.children, function (cell) {
      var align = /text-align:\s*(\w+)/.exec(cell.getAttribute("style") || "");
      if (!align) return "---";
      return align[1] === "center" ? ":---:" : align[1] === "right" ? "---:" : ":---";
    });
    var lines = rows.map(function (cells) { return "| " + cells.join(" | ") + " |"; });
    lines.splice(1, 0, "| " + rule.join(" | ") + " |");
    return lines.join("\n");
  }

  function blocksOf(parent) {
    var out = [];
    var run = "";
    function flush() {
      var text = paragraph(run);
      if (text) out.push(text);
      run = "";
    }
    parent.childNodes.forEach(function (node) {
      var tag = node.nodeType === 1 ? node.nodeName.toUpperCase() : "";
      if (!BLOCK.test(tag) && !(RAW_BLOCK.test(tag) && parent === rich)) {
        run += inline(node);
        return;
      }
      flush();
      var text = "";
      if (tag === "P") text = paragraph(inlineOf(node));
      else if (/^H[1-6]$/.test(tag)) text = "#".repeat(Number(tag.charAt(1))) + " " + inlineOf(node).replace(/\\?\n/g, " ").trim();
      else if (tag === "BLOCKQUOTE") {
        text = blocksOf(node).join("\n\n").split("\n").map(function (line) { return line ? "> " + line : ">"; }).join("\n");
      } else if (tag === "UL" || tag === "OL") text = listOf(node);
      else if (tag === "PRE") {
        var code = codeText(node).replace(/\n+$/, "");
        var lang = langOf(node);
        var ticks = fence(code, 3);
        text = ticks + lang + "\n" + code + "\n" + ticks;
      } else if (tag === "HR") text = "---";
      else if (tag === "TABLE") text = tableOf(node);
      else if (tag === "DIV" && node.classList.contains("footnote-definition")) {
        var copy = node.cloneNode(true);
        var mark = copy.querySelector(".footnote-definition-label");
        var id = mark ? mark.textContent.trim() : node.id;
        if (mark) mark.remove();
        text = "[^" + id + "]: " + indent(blocksOf(copy).join("\n\n"), "    ");
      } else if (tag === "DIV") text = blocksOf(node).join("\n\n");
      else text = rawHtml(node);
      if (text.trim()) out.push(text);
    });
    flush();
    return out;
  }

  function toMarkdown() {
    var text = blocksOf(rich).join("\n\n");
    return text ? text + "\n" : "";
  }

  function sync() {
    if (richMode && dirty) body.value = toMarkdown();
  }

  function caretTo(node, atEnd) {
    var range = document.createRange();
    range.selectNodeContents(node);
    range.collapse(!atEnd);
    var selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
  }

  function emptyParagraph() {
    return el("p", {}, [el("br")]);
  }

  // Keeps a line to type on after a picture, a video or a code block at the very end.
  function tidy() {
    if (!rich.firstChild) rich.append(emptyParagraph());
    // Chrome puts a new list or code block inside the paragraph it replaces.
    rich.querySelectorAll("p").forEach(function (p) {
      if (p.querySelector("ul, ol, pre, blockquote, p, h1, h2, h3, h4, h5, h6, table, hr")) {
        p.replaceWith.apply(p, Array.prototype.slice.call(p.childNodes));
      }
    });
    var last = rich.lastElementChild;
    if (last && /^(PRE|VIDEO|IFRAME|TABLE|HR|BLOCKQUOTE)$/i.test(last.nodeName)) rich.append(emptyParagraph());
    rich.querySelectorAll("video, iframe, audio").forEach(function (node) { node.contentEditable = "false"; });
  }

  function selectionInside() {
    var selection = window.getSelection();
    if (!selection.rangeCount) return null;
    var range = selection.getRangeAt(0);
    return rich.contains(range.commonAncestorContainer) ? range : null;
  }

  function closest(selector) {
    var range = selectionInside();
    if (!range) return null;
    var node = range.startContainer;
    if (node.nodeType !== 1) node = node.parentElement;
    var found = node && node.closest(selector);
    return found && found !== rich && rich.contains(found) ? found : null;
  }

  function blockAt(node) {
    if (node.nodeType !== 1) node = node.parentElement;
    return node && node.closest("p, li, h1, h2, h3, h4, h5, h6, blockquote, td, th, div");
  }

  function restore() {
    var live = selectionInside();
    if (live) savedRange = live.cloneRange();
    rich.focus();
    if (savedRange && rich.contains(savedRange.commonAncestorContainer)) {
      var selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(savedRange);
    } else if (!selectionInside()) {
      caretTo(rich, true);
    }
  }

  function exec(command, value) {
    document.execCommand(command, false, value);
  }

  function escapeHtml(text) {
    return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  }

  function changed() {
    dirty = true;
    var edited = closest("pre");
    if (edited) edited.dataset.stale = "1";
    tidy();
    marks();
    count();
  }

  function marks() {
    if (!richMode) return;
    var inside = !!selectionInside();
    var state = {
      bold: inside && document.queryCommandState("bold"),
      italic: inside && document.queryCommandState("italic"),
      link: !!closest("a"),
      quote: !!closest("blockquote"),
      list: !!closest("ul"),
      numbered: !!closest("ol"),
      code: !!closest("code") && !closest("pre"),
    };
    Object.keys(state).forEach(function (name) {
      var button = toolbar.querySelector('[data-cmd="' + name + '"]');
      if (button) button.setAttribute("aria-pressed", String(!!state[name]));
    });
    var heading = closest("h1, h2, h3, h4, h5, h6");
    var block = closest("pre");
    format.set(block ? "pre" : !heading ? "p" : /^H[12]$/.test(heading.nodeName) ? "h2" : "h3");
    language.root.hidden = !block;
    if (block) language.set(langOf(block));
    if (lastPre && lastPre !== block && lastPre.dataset.stale && lastPre.isConnected) colour(lastPre);
    lastPre = block;
  }

  function langOf(block) {
    if (block.dataset.lang !== undefined) return block.dataset.lang;
    var holder = block.querySelector("code[class*=language-]");
    return holder ? /language-([A-Za-z0-9]+)/.exec(holder.className)[1] : "";
  }

  // Asks the server to colour a code block again after it was edited or its language changed.
  function colour(block) {
    var code = codeText(block).replace(/\n+$/, "");
    var lang = langOf(block);
    var ticks = fence(code, 3);
    delete block.dataset.stale;
    return fetch("/admin/preview", { method: "POST", body: new URLSearchParams({ body_md: ticks + lang + "\n" + code + "\n" + ticks }) })
      .then(function (response) { return response.ok ? response.text() : ""; })
      .then(function (html) {
        var fresh = new DOMParser().parseFromString(html, "text/html").querySelector("pre");
        if (fresh && codeText(block).replace(/\n+$/, "") === code) block.innerHTML = fresh.innerHTML;
      })
      .catch(function () {});
  }

  function count() {
    var text = richMode ? rich.innerText : body.value;
    var total = (text.match(/\S+/g) || []).length;
    words.textContent = total + (total === 1 ? " word" : " words");
  }

  function setMode(rich) {
    modes.querySelectorAll("button").forEach(function (button) {
      button.setAttribute("aria-pressed", String((button.dataset.mode === "rich") === rich));
    });
    count();
  }

  function setFormat(tag) {
    restore();
    if (closest("pre") && tag !== "pre") toggleCode();
    exec("formatBlock", tag);
    changed();
  }

  function editLink() {
    var link = closest("a");
    var range = selectionInside();
    var address = window.prompt("Link address. Leave it empty to remove the link.", link ? link.getAttribute("href") : "https://");
    if (address === null) return;
    address = address.trim();
    if (link) {
      if (address) link.setAttribute("href", address);
      else link.replaceWith.apply(link, Array.prototype.slice.call(link.childNodes));
      return;
    }
    if (!address || address === "https://") return;
    if (!/^(https?:|mailto:|\/|#)/i.test(address)) address = "https://" + address;
    if (range && range.collapsed) exec("insertHTML", '<a href="' + escapeHtml(address) + '">' + escapeHtml(address) + "</a>");
    else exec("createLink", address);
  }

  function toggleCode() {
    var range = selectionInside();
    var block = closest("pre");
    if (block) {
      var lines = codeText(block).replace(/\n+$/, "").split("\n");
      block.replaceWith.apply(block, lines.map(function (line) { return el("p", {}, [line || el("br")]); }));
      return;
    }
    var mark = closest("code");
    if (mark) {
      mark.replaceWith.apply(mark, Array.prototype.slice.call(mark.childNodes));
      return;
    }
    if (range && !range.collapsed) {
      var from = blockAt(range.startContainer);
      if (from && from === blockAt(range.endContainer)) exec("insertHTML", "<code>" + escapeHtml(range.toString()) + "</code>\u200B");
      return;
    }
    exec("formatBlock", "pre");
  }

  function toggleQuote() {
    var range = selectionInside();
    if (!range) return;
    var at = range.cloneRange();
    var quote = closest("blockquote");
    if (quote) {
      quote.replaceWith.apply(quote, Array.prototype.slice.call(quote.childNodes));
    } else {
      var block = range.startContainer;
      while (block.parentNode !== rich) block = block.parentNode;
      if (block.nodeType !== 1) {
        var holder = el("p");
        block.replaceWith(holder);
        holder.append(block);
        block = holder;
      }
      quote = el("blockquote");
      block.replaceWith(quote);
      quote.append(block);
    }
    var selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(at);
  }

  function insertMedia() {
    pick({ multiple: true, imagesOnly: false }, function (items) {
      restore();
      var html = items.map(function (item) {
        if (item.kind === "video") {
          var poster = item.poster ? ' preload="none" poster="' + escapeHtml(item.poster) + '"' : ' preload="metadata"';
          return "<video controls" + poster + ' src="' + escapeHtml(item.url) + '"></video>';
        }
        return '<p><img src="' + escapeHtml(item.url) + '" alt="' + escapeHtml(item.alt || "") + '"></p>';
      });
      exec("insertHTML", html.join("") + "<p><br></p>");
      changed();
    });
  }

  function command(name) {
    restore();
    if (name === "bold" || name === "italic") exec(name);
    else if (name === "heading") {
      var heading = closest("h1, h2, h3, h4, h5, h6");
      exec("formatBlock", !heading ? "h2" : heading.nodeName === "H2" ? "h3" : "p");
    } else if (name === "quote") toggleQuote();
    else if (name === "list") exec("insertUnorderedList");
    else if (name === "numbered") exec("insertOrderedList");
    else if (name === "link") editLink();
    else if (name === "code") toggleCode();
    changed();
  }

  // "## ", "- ", "1. " and "> " at the start of a line turn it into that kind of block.
  function shortcut() {
    var block = closest("p, div");
    if (!block || block.parentNode !== rich) return;
    var typed = /^(#{1,3}|[-*]|1\.|>)[ \u00A0]$/.exec(block.textContent);
    if (!typed) return;
    block.replaceChildren(el("br"));
    caretTo(block, false);
    var kind = typed[1];
    if (kind.charAt(0) === "#") exec("formatBlock", "h" + Math.max(2, kind.length));
    else if (kind === ">") toggleQuote();
    else exec(kind === "1." ? "insertOrderedList" : "insertUnorderedList");
  }

  function showRich(html) {
    rich.innerHTML = html;
    tidy();
    richMode = true;
    dirty = false;
    rich.hidden = false;
    body.hidden = true;
    hintRich.hidden = false;
    hintMd.hidden = true;
    setMode(true);
  }

  function showMarkdown() {
    sync();
    richMode = false;
    rich.hidden = true;
    body.hidden = false;
    hintRich.hidden = true;
    hintMd.hidden = false;
    toolbar.querySelectorAll("[data-cmd]").forEach(function (button) { button.removeAttribute("aria-pressed"); });
    format.set("p");
    language.root.hidden = true;
    setMode(false);
  }

  function loadRich() {
    if (!body.value.trim()) {
      showRich("");
      return Promise.resolve();
    }
    return fetch("/admin/preview", { method: "POST", body: new URLSearchParams({ body_md: body.value }) })
      .then(function (response) {
        if (!response.ok) throw new Error();
        return response.text();
      })
      // Rendered by the server from the owner's own Markdown.
      .then(showRich)
      .catch(showMarkdown);
  }

  function remember(mode) {
    try { localStorage.setItem("beranda-editor", mode); } catch (e) {}
  }

  rich.addEventListener("input", function (event) {
    if (event.inputType === "insertText" && event.data === " ") shortcut();
    changed();
  });
  rich.addEventListener("paste", function (event) {
    event.preventDefault();
    exec("insertText", event.clipboardData.getData("text/plain"));
  });
  rich.addEventListener("keydown", function (event) {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
      event.preventDefault();
      command("link");
      return;
    }
    if (event.key !== "Enter" || event.shiftKey || event.isComposing) return;
    var quote = closest("blockquote");
    var line = closest("p, div, li");
    if (quote && line && line.nodeName !== "LI" && !line.textContent.trim() && !line.querySelector("img")) {
      // Enter on an empty line leaves the quote.
      event.preventDefault();
      var after = emptyParagraph();
      quote.after(after);
      line.remove();
      if (!quote.textContent.trim() && !quote.querySelector("img")) quote.remove();
      caretTo(after, false);
      changed();
      return;
    }
    var block = closest("pre");
    if (!block) return;
    event.preventDefault();
    var range = selectionInside();
    var tail = document.createRange();
    tail.selectNodeContents(block);
    tail.setStart(range.endContainer, range.endOffset);
    // A second Enter on an empty last line leaves the code block.
    if (range.collapsed && !codeText(tail.cloneContents()).trim() && /\n\n?$/.test(codeText(block)) && codeText(block).trim()) {
      while (block.lastChild && (block.lastChild.nodeName === "BR" || (block.lastChild.nodeType === 3 && !block.lastChild.nodeValue.trim()))) {
        block.lastChild.remove();
      }
      var next = emptyParagraph();
      block.after(next);
      caretTo(next, false);
    } else {
      exec("insertLineBreak");
    }
    changed();
  });
  rich.addEventListener("dblclick", function (event) {
    if (event.target.nodeName !== "IMG") return;
    var text = window.prompt("Describe this picture for people who can't see it.", event.target.getAttribute("alt") || "");
    if (text === null) return;
    event.target.setAttribute("alt", text.trim());
    dirty = true;
  });
  rich.addEventListener("blur", function () {
    var range = selectionInside();
    if (range) savedRange = range.cloneRange();
  });
  document.addEventListener("selectionchange", function () {
    var range = selectionInside();
    if (range) savedRange = range.cloneRange();
    marks();
  });
  editor.addEventListener("submit", sync, true);

  // A copy of the text goes to the server while typing, apart from the post, so a closed tab loses nothing.
  var keptNote = editor.querySelector("[data-kept]");
  var leaving = false;
  function typed() {
    sync();
    return new URLSearchParams({
      post_id: editor.dataset.postId || "0",
      kind: editor.elements.kind.value,
      title: editor.elements.title.value,
      summary: editor.elements.summary.value,
      body_md: body.value
    });
  }
  var lastKept = typed().toString();
  editor.addEventListener("submit", function () { leaving = true; });
  setInterval(function () {
    var now = typed();
    var text = now.toString();
    if (leaving || text === lastKept || !(now.get("title") || now.get("body_md"))) return;
    fetch("/admin/autosave", { method: "POST", body: now, headers: { Accept: "application/json" } })
      .then(function (res) { return res.ok ? res.json() : Promise.reject(); })
      .then(function (reply) {
        lastKept = text;
        keptNote.textContent = "Copy kept at " + reply.kept + ".";
      })
      .catch(function () {
        keptNote.textContent = "Couldn't keep a copy just now. Save to be safe.";
      });
  }, 10000);
  document.addEventListener("keydown", function (event) {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
      event.preventDefault();
      editor.requestSubmit(editor.querySelector('button[name="action"][value="save"]'));
    }
  });

  function replaceSelection(build) {
    var start = body.selectionStart;
    var end = body.selectionEnd;
    var result = build(body.value.slice(start, end));
    body.setRangeText(result.text, start, end, "end");
    if (result.select) body.setSelectionRange(start + result.select[0], start + result.select[1]);
    body.focus();
  }

  var area = body.closest(".field");
  area.addEventListener("mousedown", function (event) {
    if (richMode && event.target.closest(".toolbar button, .add-media")) event.preventDefault();
  });
  modes.addEventListener("click", function (event) {
    var button = event.target.closest("button");
    if (!button || (button.dataset.mode === "rich") === richMode) return;
    if (richMode) {
      showMarkdown();
      remember("markdown");
      body.focus();
    } else {
      loadRich().then(function () { if (richMode) rich.focus(); });
      remember("rich");
    }
  });
  body.addEventListener("input", count);
  area.addEventListener("click", function (event) {
    var button = event.target.closest(".toolbar > button, .add-media");
    if (!button) return;
    if (richMode) {
      if (button.dataset.cmd === "media") insertMedia();
      else command(button.dataset.cmd);
      return;
    }
    if (button.dataset.wrap) {
      var mark = button.dataset.wrap;
      replaceSelection(function (selected) {
        var inner = selected || "text";
        return { text: mark + inner + mark, select: [mark.length, mark.length + inner.length] };
      });
    } else if (button.dataset.prefix) {
      var prefix = button.dataset.prefix;
      replaceSelection(function (selected) {
        var lines = (selected || "text").split("\n").map(function (line) { return prefix + line; });
        return { text: lines.join("\n") };
      });
    } else if (button.hasAttribute("data-link")) {
      replaceSelection(function (selected) {
        var label = selected || "link text";
        return { text: "[" + label + "](https://)", select: [label.length + 3, label.length + 11] };
      });
    } else if (button.hasAttribute("data-insert-media")) {
      var at = body.selectionEnd;
      pick({ multiple: true, imagesOnly: false }, function (items) {
        var blocks = items.map(function (item) {
          return item.kind === "video"
            ? '<video controls preload="' + (item.poster ? 'none" poster="' + item.poster : "metadata") + '" src="' + item.url + '"></video>'
            : "![" + (item.alt || "Describe this image") + "](" + item.url + ")";
        });
        body.setRangeText("\n\n" + blocks.join("\n\n") + "\n\n", at, at, "end");
        body.focus();
      });
    }
  });

  modes.hidden = false;
  count();
  exec("defaultParagraphSeparator", "p");
  var preferred = "rich";
  try { preferred = localStorage.getItem("beranda-editor") || "rich"; } catch (e) {}
  if (preferred === "rich") loadRich();
})();
