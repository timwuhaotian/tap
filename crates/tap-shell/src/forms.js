// Based on Search's form script (Forms.swift `FormRelay.script`). See forms.rs.
(function () {
  if (window.__tapForms) return;

  var tracked = null;
  // The first visible password box.
  function passwordBox() {
    var boxes = document.querySelectorAll('input[type="password"]');
    for (var p = 0; p < boxes.length; p++) {
      var b = boxes[p];
      var r = b.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) { tracked = b; return b; }
    }
    tracked = null;
    return null;
  }

  // The password box, and the last box before it that could hold a name.
  function pair() {
    var pass = passwordBox();
    if (!pass) return null;
    var scope = pass.form || (pass.closest && pass.closest('form')) || document;
    var all = scope.querySelectorAll('input');
    var user = null;
    for (var i = 0; i < all.length; i++) {
      if (all[i] === pass) break;
      var kind = (all[i].type || 'text').toLowerCase();
      if (kind === 'text' || kind === 'email' || kind === 'tel') user = all[i];
    }
    return { user: user, pass: pass };
  }

  // Which boxes a saved account is offered in. Strict on purpose, as
  // Safari's and Chrome's are: an account list under a project's name
  // or a message is noise, and a pick there types a login into a page
  // that never asked for one (#631).
  //
  // A password box, unless it is for a new password. A name box beside
  // a password, in its form or saying it is one. Or, with no password
  // box in sight — impots.gouv.fr, Google, Microsoft, Okta, which ask
  // for the name first — a box that says it takes a name, an address
  // or a phone number, alone in its form or nearly, and never one for
  // a search, a code, a title, a message or a checkout. Its page then
  // has to look like a sign-in's (its address, its form's, a button
  // labelled Next or Sign in) for the site's other hosts' accounts to
  // come; otherwise only accounts kept for this very host do (wide:
  // false).
  function texty(el) {
    if (!el || (el.tagName || '').toLowerCase() !== 'input' || el.disabled || el.readOnly) return false;
    var kind = (el.type || 'text').toLowerCase();
    if (['text', 'email', 'tel', 'number'].indexOf(kind) < 0) return false;
    var r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }
  function tokens(el) {
    return (el.getAttribute('autocomplete') || '').toLowerCase().split(/\s+/).filter(Boolean);
  }
  // autocomplete says it is something else: a person's name, an
  // organisation, an address, a card, a code, a delivery's email.
  var foreign = /^(name|honorific-prefix|given-name|additional-name|family-name|honorific-suffix|nickname|organization|organization-title|one-time-code|new-password|street-address|postal-code|country|country-name|bday(-.*)?|sex|url|photo|language|impp|transaction-.*|cc-.*|address-.*|shipping|billing)$/;
  function elsewhere(el) { return tokens(el).some(function (t) { return foreign.test(t); }); }
  function vouched(el) {
    return tokens(el).some(function (t) { return /^(username|email|webauthn)$/.test(t); });
  }
  function labels(el) {
    var out = [];
    try { (el.labels || []).forEach(function (l) { out.push(l.textContent || ''); }); } catch (e) {}
    var by = el.getAttribute('aria-labelledby');
    if (by) by.split(/\s+/).forEach(function (id) {
      var l = document.getElementById(id);
      if (l) out.push(l.textContent || '');
    });
    return out.join(' ').slice(0, 200);
  }
  function words(el) {
    return [el.name, el.id, el.getAttribute('aria-label'), el.getAttribute('placeholder'), labels(el)]
      .join(' ').toLowerCase();
  }
  function aside(el) {
    if (/^(q|to|cc|bcc|subject)$/.test(((el.name || '') + '').toLowerCase()) || /^(q|to|cc|bcc|subject)$/.test((el.id || '').toLowerCase())) return true;
    if (/(^|[\s_\-\[])title($|[\s_\-\]])|query|search|recherche|suche|buscar|otp|otc|one-time|captcha|code|coupon|promo|voucher|gift|recipient|destinataire|comment|message|description|project|projet/.test(words(el))) return true;
    return !!(el.closest && el.closest('[role="search"], [role="combobox"] input, form[role="search"]'))
      || (el.getAttribute('role') || '') === 'combobox' && !vouched(el);
  }
  // What a box says it takes: a name to sign in with, in a few languages.
  var who = /user|login|log-in|logon|e-?mail|courriel|correo|identifi|account|compte|cuenta|konto|phone|mobile|portable|t[e\u00e9]l[e\u00e9]phone|benutzer|nutzer|anmelde|usuario|utente|utilizador|gebruiker|nom d.utilisateur|fiscal|(^|[\s_\-])spi($|[\s_\-])/;
  function claimsName(el) {
    return vouched(el) || (el.type || '').toLowerCase() === 'email' || who.test(words(el));
  }
  // A form, or a page, that is clearly about something else.
  var otherForm = /project|projet|title|titre|descri|comment|message|compose|reply|(?<!e-?mail[\s_\-]?)address|adresse|coupon|promo|newsletter|subscri|abonn|checkout|cart|basket|panier|shipping|billing|payment|paiement|search|contact|feedback|survey|invite|share/;
  var otherPage = /checkout|\/cart|basket|panier|commande|payment|paiement|newsletter|subscribe|abonnement/;
  function about(scope) {
    if (!scope || scope === document || !scope.getAttribute) return '';
    return [scope.id, scope.getAttribute('name'), scope.getAttribute('class'), scope.getAttribute('aria-label'),
      scope.getAttribute('action')].join(' ').toLowerCase();
  }
  // The page looks like a sign-in: its address or its form's says so,
  // or a button near the box is a sign-in's.
  var signInPath = /log-?in|log-?on|sign-?in|sign_in|signon|auth(?!or)|account|identif|connexion|connect|session|sso|saml|idp/;
  var signInHost = /^(login|signin|auth|accounts?|sso|id|idp|identity|connexion|connect|secure|compte)\./;
  var signInButton = /^(next|continue|continuer|suivant|sign ?in|log ?in|login|log on|se connecter|connexion|me connecter|s.identifier|weiter|anmelden|einloggen|siguiente|continuar|iniciar sesi[o\u00f3]n|entrar|acceder|avanti|accedi|volgende|inloggen|doorgaan|dalej|zaloguj)(\s|$)/;
  function looksLikeSignIn(el, scope) {
    if (signInHost.test(location.hostname) || signInPath.test(location.pathname.toLowerCase())) return true;
    var action = scope && scope.getAttribute ? scope.getAttribute('action') : '';
    if (action) {
      try { if (signInPath.test(new URL(action, location.href).pathname.toLowerCase())) return true; } catch (e) {}
    }
    // The nearest buttons: the form's, or those of the few boxes around
    // the field when there is no form (Google's Next is outside it).
    var near = el;
    for (var up = 0; near && up < 5; up++, near = near.parentElement) {
      var buttons = near.querySelectorAll('button, input[type="submit"], [role="button"]');
      for (var i = 0; i < buttons.length && i < 20; i++) {
        var b = buttons[i];
        var said = ((b.tagName || '').toLowerCase() === 'input' ? b.value : b.textContent) || b.getAttribute('aria-label') || '';
        said = said.replace(/[^\p{L}\s']/gu, ' ').replace(/\s+/g, ' ').trim().toLowerCase();
        if (said.length <= 40 && signInButton.test(said)) return true;
      }
      if (near === scope) break;
    }
    return false;
  }
  // The name box of a sign-in that asks for the password on the next
  // page: "wide", "exact" (only this host's accounts), or nothing.
  function firstStep(el) {
    if (!texty(el) || aside(el) || elsewhere(el) || !claimsName(el)) return null;
    var scope = el.form || (el.closest && el.closest('form')) || document;
    if (otherForm.test(about(scope)) || otherPage.test(location.pathname.toLowerCase())) return null;
    var all = scope.querySelectorAll('input'), others = 0;
    for (var i = 0; i < all.length; i++) {
      if (all[i] !== el && texty(all[i]) && !aside(all[i])) others++;
    }
    if (others > (vouched(el) ? 1 : 0)) return null;
    if (!vouched(el) && !scope.querySelector('button, input[type="submit"], input[type="image"], [role="button"]')) return null;
    return looksLikeSignIn(el, scope) ? 'wide' : 'exact';
  }
  function nameBox(el) { return !!firstStep(el); }
  function newPassword(el) { return tokens(el).indexOf('new-password') >= 0; }
  // What a box the caret is in is offered: null for nothing.
  function judge(el) {
    if (!el || (el.tagName || '').toLowerCase() !== 'input') return null;
    var both = pair();
    if (both) {
      if (el === both.pass) return newPassword(el) ? null : { name: false, wide: true };
      if (el !== both.user || newPassword(both.pass)) return null;
      if (aside(el) || elsewhere(el)) return null;
      var together = !!el.form && el.form === both.pass.form;
      return together || claimsName(el) ? { name: false, wide: true } : null;
    }
    var step = firstStep(el);
    return step ? { name: true, wide: step === 'wide' } : null;
  }
  // The name box of a first step, if this page is one: the box the
  // caret is in, or else the one box on the page that is. A page with
  // more than a handful of boxes to type in is not a first step.
  function named() {
    if (passwordBox()) return null;
    var el = document.activeElement;
    if (nameBox(el)) return el;
    var all = document.querySelectorAll('input'), seen = [];
    for (var i = 0; i < all.length; i++) {
      if (texty(all[i]) && !aside(all[i])) seen.push(all[i]);
      if (seen.length > 6) return null;
    }
    for (var j = 0; j < seen.length; j++) { if (nameBox(seen[j])) return seen[j]; }
    return null;
  }

  function put(box, value) {
    if (!box) return;
    var setter = Object.getOwnPropertyDescriptor(
      window.HTMLInputElement.prototype, 'value'
    );
    if (setter && setter.set) { setter.set.call(box, value); } else { box.value = value; }
    box.dispatchEvent(new Event('input', { bubbles: true }));
    box.dispatchEvent(new Event('change', { bubbles: true }));
  }

  // What was typed by hand and not yet sent, box by box. A page whose
  // boxes still hold it is not put to sleep: waking it couldn't bring
  // that back. A box emptied by sending — a chat's composer — no longer
  // counts, and neither does a search box.
  var typed = [];
  document.addEventListener('input', function (e) {
    if (!e.isTrusted) return;
    var el = e.target;
    if (!el || typed.indexOf(el) >= 0) return;
    typed.push(el);
    if (typed.length > 40) typed.shift();
  }, true);
  function unsaved() {
    for (var i = 0; i < typed.length; i++) {
      var el = typed[i];
      if (!el.isConnected) continue;
      var tag = (el.tagName || '').toLowerCase();
      if (tag === 'textarea') {
        if (el.value.trim() && el.value !== el.defaultValue) return true;
      } else if (tag === 'input') {
        var kind = (el.type || 'text').toLowerCase();
        if (['text', 'email', 'url', 'tel', 'number'].indexOf(kind) < 0) continue;
        if (el.value.trim() && el.value !== el.defaultValue) return true;
      } else if (el.isContentEditable) {
        if ((el.textContent || '').trim()) return true;
      }
    }
    return false;
  }

  window.__tapForms = {
    unsaved: unsaved,
    // A pick is a choice: it puts in the name even over one the page
    // already holds (an autofill's), unlike autofill above.
    fill: function (user, password) {
      var both = pair();
      if (!both) return false;
      if (both.user) put(both.user, user);
      put(both.pass, password);
      return true;
    },
    // The same pair, filled on its own when the form is found: only into
    // empty boxes, never a new password, and never a pair the list would
    // not hang from (a pick is a choice, this is not). A password alone —
    // the second step of a sign-in — takes it.
    autofill: function (user, password) {
      var both = pair();
      if (!both || newPassword(both.pass) || both.pass.value) return false;
      if (both.user) {
        if (both.user.value && both.user.value !== user) return false;
        if (aside(both.user) || elsewhere(both.user)) return false;
        var together = !!both.user.form && both.user.form === both.pass.form;
        if (!together && !claimsName(both.user)) return false;
        if (!both.user.value) put(both.user, user);
      }
      put(both.pass, password);
      return true;
    },
    // The name alone, into a first step's box: there is no password
    // box yet, and none is filled anywhere.
    name: function (user) {
      var box = named();
      if (!box) return false;
      put(box, user);
      return true;
    },
    // Whether there is still a sign-in on the page. Asked after a
    // password went out, to tell a sign-in that took from one refused.
    hasPassword: function () { return !!passwordBox(); },
    // What a box would be offered, for the tests: null, or whether a
    // pick puts in the name alone and whether the site's other hosts'
    // accounts come too.
    verdict: function (el) { return judge(el || document.activeElement); }
  };

  // What is in the boxes when they are sent. Said every time — a click
  // on "show password" says it too — because the browser only listens
  // once the page has moved on, and keeps the last thing it heard.
  //
  // A first step says the name it is sending: the page after it asks
  // for the password alone, and the name is what the browser saves it
  // under.
  function offer() {
    var both = pair();
    if (!both) {
      var box = named();
      var name = box ? box.value.trim() : '';
      if (name) window.webkit.messageHandlers.tapForms.postMessage({ kind: 'name', user: name });
      return;
    }
    if (!both.pass.value) return;
    window.webkit.messageHandlers.tapForms.postMessage({
      kind: 'submit',
      user: both.user ? both.user.value : '',
      password: both.pass.value
    });
  }

  document.addEventListener('submit', offer, true);
  document.addEventListener('keydown', function (e) {
    if (e.key !== 'Enter') return;
    var both = pair();
    if (both && (document.activeElement === both.pass || document.activeElement === both.user)) offer();
    else if (!both && nameBox(document.activeElement)) offer();
  }, true);
  // Plenty of sign-in buttons aren't in a form and never fire submit.
  document.addEventListener('click', function (e) {
    var el = e.target;
    if (!el || !el.closest) return;
    if (el.closest('button, input[type="submit"], [role="button"]')) {
      setTimeout(offer, 0);
    }
  }, true);

  var told = false;
  function tell(box) {
    if (told || !(box || passwordBox())) return;
    told = true;
    window.webkit.messageHandlers.tapForms.postMessage({ kind: 'form' });
  }
  if (document.readyState === 'complete') { tell(); }
  else { window.addEventListener('load', tell); }
  // A form the page builds for itself, a moment after it loads — or the
  // password step of a sign-in that asks for the name first.
  setTimeout(tell, 700);
  setTimeout(tell, 2200);
  // The boxes going away without a new page — a sign-in done in place —
  // is the other way a sign-in shows it took.
  //
  // Only a changed subtree that can hold a password schedules a look, a
  // quarter of a second later: a chat writing out its answer changes the
  // page on every word, and looking for boxes through the whole page each
  // time made a long conversation slower with every word it wrote.
  //
  // Each such change starts the quarter second over and drops whatever the
  // last look was settling: a box back while a going-away was about to be
  // called a sign-in makes that verdict moot, and only the last change of a
  // run is settled, the quarter second and 400 ms after it.
  var settling = null, looking = null;
  function look() {
    looking = null;
    var box = passwordBox();
    if (box) {
      // A box come back after the page said it had none: told again, as a
      // page's first form is. One that came and went in the same run is not.
      tell(box);
      return;
    }
    told = false;
    clearTimeout(settling);
    settling = setTimeout(function () {
      settling = null;
      if (passwordBox()) return;
      window.webkit.messageHandlers.tapForms.postMessage({ kind: 'settled' });
    }, 400);
  }
  function passwordWithin(node) {
    return !!(node && node.nodeType === 1 &&
      (node.matches('input[type="password"]') || node.querySelector('input[type="password"]')));
  }
  function passwordChanged(nodes, removed) {
    for (var i = 0; i < nodes.length; i++) {
      var node = nodes[i];
      if (passwordWithin(node) || removed && tracked &&
          (node === tracked || node.nodeType === 1 && node.contains(tracked))) return true;
    }
    return false;
  }
  new MutationObserver(function (records) {
    for (var i = 0; i < records.length; i++) {
      if (passwordChanged(records[i].addedNodes, false) ||
          passwordChanged(records[i].removedNodes, true)) {
        clearTimeout(settling);
        settling = null;
        clearTimeout(looking);
        looking = setTimeout(look, 250);
        return;
      }
    }
  }).observe(document.documentElement, { childList: true, subtree: true });

  // Whether the caret is somewhere on the page that takes typing.
  //
  // The browser gives Tab to its own row of tabs, which is right until you
  // are filling something in: plenty of fields offer a completion you take
  // with Tab, and stealing the key there would make them unusable.
  function editable(el) {
    if (!el) return false;
    var tag = (el.tagName || '').toLowerCase();
    if (tag === 'textarea') return true;
    if (el.isContentEditable === true) return true;
    if (el.getAttribute && el.getAttribute('role') === 'textbox') return true;
    // A document that types into a frame of its own — Google Docs keeps
    // the caret there. ⌘⇧V is that document's paste, so the frame counts.
    if (tag === 'iframe') {
      try { return editable(el.contentDocument && el.contentDocument.activeElement); }
      catch (e) { return false; }
    }
    if (tag !== 'input') return false;
    var kind = (el.type || 'text').toLowerCase();
    return ['text', 'search', 'email', 'url', 'tel', 'password', 'number',
            'date', 'datetime-local', 'month', 'week', 'time'].indexOf(kind) >= 0;
  }

  // What was last said, so a scroll can keep quiet when nothing moved
  // that anyone is listening for.
  var said = null;
  // A box the page says takes a passkey: autocomplete="username webauthn".
  function forPasskeys(el) {
    return !!(el && (el.tagName || '').toLowerCase() === 'input' &&
      /(^|\s)webauthn(\s|$)/i.test(el.getAttribute('autocomplete') || ''));
  }
  // What the box the caret is in was judged to be: judged again when the
  // caret moves, not on every frame of a scroll, which only moves it.
  var judged = { el: null, verdict: null };
  function caret(scrolled) {
    var el = document.activeElement;
    // The boxes are only looked for with the caret in one: this runs on
    // every frame of every scroll, and looking goes through the whole page.
    if (scrolled !== true || judged.el !== el) judged = { el: el, verdict: judge(el) };
    var verdict = judged.verdict;
    var rect = null;
    // A first step's name box: the accounts hang from it as from a
    // name box beside a password, and a pick puts in the name alone.
    var passwords = !!verdict;
    var name = !!(verdict && verdict.name);
    var wide = !verdict || verdict.wide;
    if (passwords || forPasskeys(el)) {
      var r = el.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) rect = { x: r.left, y: r.top, w: r.width, h: r.height };
    }
    var typing = editable(el);
    var now = typing + (rect ? ' ' + passwords + ' ' + name + ' ' + wide + ' ' + rect.x + ' ' + rect.y + ' ' + rect.w + ' ' + rect.h : '');
    if (scrolled === true && now === said) return;
    said = now;
    window.webkit.messageHandlers.tapForms.postMessage({
      kind: 'focus',
      typing: typing,
      rect: rect,
      passwords: passwords,
      name: name,
      wide: wide
    });
  }

  // The box moves when the page scrolls or the window changes size, and
  // whatever hangs from it has to move too. Once a frame at most, and
  // only when something did change: with the caret nowhere near a sign-in,
  // every frame of every scroll used to send the same answer again.
  var moving = false;
  function moved() {
    if (moving) return;
    moving = true;
    requestAnimationFrame(function () { moving = false; caret(true); });
  }
  window.addEventListener('scroll', moved, true);
  window.addEventListener('resize', moved);

  // A page's full screen, in and out. WebKit's own state says it first
  // (Tab.immersed follows web.fullscreenState): in once WebKit has the
  // page in its window, back as it starts to give it back. This comes
  // after each and is only a fallback. It used to be said early, on the
  // request itself, which laid the page out at the whole window's size
  // in ours a moment before WebKit took it, and the way back then
  // started from that size.
  function immersed() {
    var on = !!(document.fullscreenElement || document.webkitFullscreenElement);
    window.webkit.messageHandlers.tapForms.postMessage({
      kind: 'fullscreen', on: on
    });
  }
  document.addEventListener('fullscreenchange', immersed, true);
  document.addEventListener('webkitfullscreenchange', immersed, true);

  // How far the page has been read, for the tab's reading fill (Search's
  // ScrollRelay): said once a frame at most while it scrolls, and once
  // now. Said from here rather than asked for: a script the app runs in
  // the page ends the page's user activation, and asking four times a
  // second had full-screen buttons refused.
  var reading = false;
  var saidRead = -1;
  function read() {
    var root = document.documentElement;
    var y = window.scrollY || root.scrollTop || 0;
    var ceiling = Math.max(1, (root.scrollHeight || 0) - window.innerHeight);
    // The app keeps the reading in hundredths, so a frame that doesn't move
    // the hundredth has nothing to say: on a long page most scroll frames
    // were a message across and back for no change at all.
    var percent = Math.round(Math.min(1, Math.max(0, y / ceiling)) * 100);
    if (percent === saidRead) { return; }
    saidRead = percent;
    window.webkit.messageHandlers.tapForms.postMessage({ kind: 'reading', y: y, max: ceiling });
  }
  window.addEventListener('scroll', function () {
    if (reading) return;
    reading = true;
    requestAnimationFrame(function () { reading = false; read(); });
  }, { passive: true });
  read();

  document.addEventListener('focusin', caret, true);
  document.addEventListener('focusout', function () { setTimeout(caret, 0); }, true);
  document.addEventListener('mouseup', function () { setTimeout(caret, 0); }, true);
  caret();
})();
