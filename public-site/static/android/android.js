(() => {
  const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  // Material 3 Expressive: separate spatial and color/alpha springs (mass = 1).
  // https://github.com/androidx/androidx/blob/androidx-main/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ExpressiveMotionTokens.kt
  const tokens = {
    spatial: { damping: 0.8, stiffness: 380 },
    fastSpatial: { damping: 0.6, stiffness: 800 },
    slowSpatial: { damping: 0.8, stiffness: 200 },
    effects: { damping: 1, stiffness: 1600 },
    fastEffects: { damping: 1, stiffness: 3800 },
  };
  const springs = {};
  const running = new Set();
  const byElement = new WeakMap();

  // Sample the spring response for WAAPI and CSS linear(), with no runtime dependency.
  for (const [name, token] of Object.entries(tokens)) {
    const omega = Math.sqrt(token.stiffness);
    const zeta = token.damping;
    const damped = omega * Math.sqrt(1 - zeta * zeta);
    const values = [0];
    let resting = 0;
    for (let frame = 1; frame <= 240; frame++) {
      const t = frame / 120;
      const progress = zeta === 1
        ? 1 - (1 + omega * t) * Math.exp(-omega * t)
        : 1 - Math.exp(-zeta * omega * t) *
          (Math.cos(damped * t) + zeta * omega / damped * Math.sin(damped * t));
      const velocity = (progress - values[values.length - 1]) * 120;
      values.push(progress);
      resting = Math.abs(1 - progress) < 0.001 && Math.abs(velocity) < 0.01 ? resting + 1 : 0;
      if (resting >= 4) break;
    }
    values[values.length - 1] = 1;
    springs[name] = { values, duration: (values.length - 1) / 120 * 1000 };
    if (CSS.supports('animation-timing-function', 'linear(0, 1)')) {
      const key = name.replace(/[A-Z]/g, letter => `-${letter.toLowerCase()}`);
      document.body.style.setProperty(`--a-motion-${key}`, `linear(${values.map(n => n.toFixed(5)).join(',')})`);
      document.body.style.setProperty(`--a-motion-${key}-time`, `${springs[name].duration}ms`);
    }
  }

  function move(element, scheme, property, frame, delay = 0) {
    let animations = byElement.get(element);
    if (!animations) byElement.set(element, animations = new Map());
    animations.get(property)?.cancel();
    if (reducedMotion.matches || !element.animate) return;
    const spring = springs[scheme];
    const animation = element.animate(spring.values.map(frame), {
      duration: spring.duration, delay, easing: 'linear', fill: 'both',
    });
    animations.set(property, animation);
    running.add(animation);
    animation.finished.then(() => {
      if (animations.get(property) === animation) {
        animations.delete(property);
        animation.cancel(); // Final appearance is already the normal CSS state.
      }
    }).catch(() => {}).finally(() => running.delete(animation));
  }

  // One entrance for the complete product stage. Text and actions remain available.
  const hero = document.querySelector('.a-hero-visual');
  if (hero) move(hero, 'slowSpatial', 'transform', p => ({ transform: `scale(${0.96 + 0.04 * p})` }));

  // Visual-only cipher text settles once; assistive technology gets the real copy.
  const heroCipher = Array.from(document.querySelectorAll('[data-hero-cipher]'), element => ({ element, text: element.textContent }));
  if (hero && heroCipher.length) {
    let started = false;
    let cipherFrame = 0;
    const settleCipher = () => {
      cancelAnimationFrame(cipherFrame);
      cipherFrame = 0;
      heroCipher.forEach(({ element, text }) => { element.textContent = text; });
    };
    const revealCipher = () => {
      if (started) return;
      started = true;
      if (reducedMotion.matches) return;
      const alphabet = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789';
      const start = performance.now();
      let lastTick = -1;
      const tick = now => {
        const elapsed = now - start;
        if (elapsed >= 1450 || reducedMotion.matches || document.hidden) { settleCipher(); return; }
        const frame = Math.floor(elapsed / 65);
        if (frame !== lastTick) {
          lastTick = frame;
          const progress = Math.max(0, (elapsed - 220) / 1100);
          heroCipher.forEach(({ element, text }) => {
            element.textContent = Array.from(text, (letter, index) =>
              !/[A-Za-z0-9]/.test(letter) || index / text.length <= progress
                ? letter : alphabet[Math.floor(Math.random() * alphabet.length)]).join('');
          });
        }
        cipherFrame = requestAnimationFrame(tick);
      };
      cipherFrame = requestAnimationFrame(tick);
    };
    if ('IntersectionObserver' in window) {
      const observer = new IntersectionObserver(entries => {
        if (entries.some(entry => entry.isIntersecting)) { revealCipher(); observer.disconnect(); }
      }, { threshold: .35 });
      observer.observe(hero);
    } else revealCipher();
    reducedMotion.addEventListener('change', () => { if (reducedMotion.matches) settleCipher(); });
    document.addEventListener('visibilitychange', () => { if (document.hidden) settleCipher(); });
  }

  const nav = document.querySelector('.a-nav');
  const heroSection = document.querySelector('.a-hero');
  const navDownload = nav?.querySelector('.a-nav-download');
  if (nav && heroSection) {
    let lastY = Math.max(0, window.scrollY);
    let direction = 0;
    let travel = 0;
    let scrollFrame = 0;
    const downloadScrollBuffer = 80;
    const updateDownload = () => {
      if (!navDownload) return;
      const visible = heroSection.getBoundingClientRect().bottom <= -downloadScrollBuffer && !nav.classList.contains('is-scroll-hidden');
      navDownload.classList.toggle('is-download-visible', visible);
      navDownload.inert = !visible;
      navDownload.setAttribute('aria-hidden', String(!visible));
    };
    const showNav = () => { nav.classList.remove('is-scroll-hidden'); updateDownload(); };
    const updateNav = () => {
      scrollFrame = 0;
      const y = Math.max(0, Math.min(window.scrollY, document.documentElement.scrollHeight - window.innerHeight));
      const delta = y - lastY;
      lastY = y;
      const pastHero = heroSection.getBoundingClientRect().bottom <= 0;
      updateDownload();
      if (!pastHero || nav.querySelector(':focus-visible')) {
        showNav();
        direction = 0;
        travel = 0;
        return;
      }
      if (Math.abs(delta) < 0.5) return;
      const nextDirection = Math.sign(delta);
      travel = nextDirection === direction ? travel + Math.abs(delta) : Math.abs(delta);
      direction = nextDirection;
      // Ignore tiny scroll jitter; upward scrolling reveals the navigation sooner.
      if (direction < 0 && travel >= 8) showNav();
      if (direction > 0 && travel >= 12) { nav.classList.add('is-scroll-hidden'); updateDownload(); }
    };
    const queueNavUpdate = () => {
      if (!scrollFrame) scrollFrame = requestAnimationFrame(updateNav);
    };
    window.addEventListener('scroll', queueNavUpdate, { passive: true });
    window.addEventListener('resize', queueNavUpdate);
    nav.addEventListener('focusin', showNav);
    queueNavUpdate();
  }

  // Enhance native disclosures: keep `open` until the closing animation finishes.
  // Interruptions start from the current presentation, including rapid reversals.
  document.querySelectorAll('.a-faq-item').forEach(item => {
    const summary = item.querySelector('summary');
    const answer = item.querySelector('.a-faq-answer');
    const inner = item.querySelector('.a-faq-answer-inner');
    if (!summary || !answer || !inner || !answer.animate) return;
    let expanded = item.open;
    let animation = null;
    summary.setAttribute('aria-controls', answer.id);

    const syncState = () => {
      item.dataset.expanded = String(expanded);
      summary.setAttribute('aria-expanded', String(expanded));
      answer.inert = !expanded;
    };
    const settle = current => {
      if (animation !== current) return;
      animation = null;
      item.open = expanded;
      running.delete(current);
      current.cancel();
    };
    syncState();

    summary.addEventListener('click', event => {
      event.preventDefault();
      const height = item.open ? answer.getBoundingClientRect().height : 0;
      const style = getComputedStyle(answer);
      const opacity = item.open ? Number(style.opacity) : 0;
      const translate = !item.open ? -6 : style.transform === 'none'
        ? 0 : new DOMMatrixReadOnly(style.transform).m42;
      if (animation) {
        animation.onfinish = null;
        animation.oncancel = null;
        running.delete(animation);
        animation.cancel();
        animation = null;
      }
      expanded = !expanded;
      syncState();
      if (reducedMotion.matches) {
        item.open = expanded;
        return;
      }
      item.open = true;
      const naturalHeight = inner.getBoundingClientRect().height;
      const targetHeight = expanded ? naturalHeight : 0;
      const targetOpacity = expanded ? 1 : 0;
      const targetTranslate = expanded ? 0 : -6;
      const spring = springs[expanded ? 'spatial' : 'effects'];
      const distance = Math.min(1, Math.abs(targetHeight - height) / Math.max(1, naturalHeight));
      const current = answer.animate(spring.values.map(p => ({
        height: `${Math.max(0, height + (targetHeight - height) * p)}px`,
        opacity: Math.max(0, Math.min(1, opacity + (targetOpacity - opacity) * p)),
        transform: `translateY(${translate + (targetTranslate - translate) * p}px)`,
      })), {
        duration: Math.max(100, spring.duration * distance),
        easing: 'linear', fill: 'both',
      });
      animation = current;
      running.add(current);
      current.onfinish = () => settle(current);
      current.oncancel = () => settle(current);
    });
    // Browser Find can open native details without a click.
    item.addEventListener('toggle', () => {
      if (!animation) { expanded = item.open; syncState(); }
    });
  });

  const agentIntro = document.querySelector('[data-agent-intro]');
  if (agentIntro) {
    const floats = Array.from(agentIntro.querySelectorAll('[data-agent-float]'));
    let entered = false;
    const revealTools = () => {
      if (entered) return;
      entered = true;
      agentIntro.classList.remove('is-orbit-ready');
      if (reducedMotion.matches) return;
      floats.forEach((element, index) => {
        const x = [16, 12, -16, -12][index] || 0;
        const y = index % 2 ? 12 : -12;
        move(element, 'spatial', 'transform', p => ({
          transform: `translate(${x * (1 - p)}px,${y * (1 - p)}px) scale(${0.92 + 0.08 * p})`,
        }), [0, 90, 45, 125][index] || 0);
        move(element, 'effects', 'opacity', p => ({ opacity: p }), [0, 90, 45, 125][index] || 0);
      });
    };
    if (!reducedMotion.matches && 'IntersectionObserver' in window) {
      agentIntro.classList.add('is-orbit-ready');
      const enter = new IntersectionObserver(entries => {
        if (entries.some(entry => entry.isIntersecting)) {
          revealTools();
          enter.disconnect();
        }
      }, { threshold: 0.25 });
      enter.observe(agentIntro);
      agentIntro.addEventListener('focusin', revealTools, { once: true });
      reducedMotion.addEventListener('change', () => {
        if (reducedMotion.matches) { revealTools(); enter.disconnect(); }
      });
    } else revealTools();

    // Keep the shape, label, and hit target still. Separate inner layers let the
    // ambient bob and the pointer response compose without fighting the entrance.
    const marks = floats.map(element => element.querySelector('.a-agent-float-art img'));
    const finePointer = window.matchMedia('(hover: hover) and (pointer: fine)');
    let pointerFrame = 0;
    let pointer = null;
    let toolsVisible = false;
    const pauseLook = () => {
      cancelAnimationFrame(pointerFrame);
      pointerFrame = 0;
      // Keep the last applied transform when tracking pauses.
    };
    const updateLook = () => {
      pointerFrame = 0;
      if (!pointer || reducedMotion.matches || !finePointer.matches || !toolsVisible) return;
      marks.forEach(mark => {
        const art = mark.closest('.a-agent-float-art');
        const box = art.getBoundingClientRect();
        const x = Math.max(-1, Math.min(1, (pointer.x - box.left - box.width / 2) / 260));
        const y = Math.max(-1, Math.min(1, (pointer.y - box.top - box.height / 2) / 200));
        art.style.setProperty('--a-look-x', `${(x * 8).toFixed(2)}px`);
        art.style.setProperty('--a-look-y', `${(y * 8).toFixed(2)}px`);
        art.style.setProperty('--a-look-rx', `${(-y * 10).toFixed(2)}deg`);
        art.style.setProperty('--a-look-ry', `${(x * 10).toFixed(2)}deg`);
      });
    };
    const queueLook = () => {
      if (toolsVisible && pointer && !pointerFrame && !reducedMotion.matches && finePointer.matches) {
        pointerFrame = requestAnimationFrame(updateLook);
      }
    };
    // Track across the viewport, including outside the intro's bounds.
    window.addEventListener('pointermove', event => {
      if (event.pointerType !== 'mouse' || reducedMotion.matches || !finePointer.matches) return;
      pointer = { x: event.clientX, y: event.clientY };
      queueLook();
    }, { passive: true });
    const forgetPointer = () => { pointer = null; pauseLook(); };
    document.documentElement.addEventListener('pointerleave', forgetPointer);
    window.addEventListener('blur', forgetPointer);
    window.addEventListener('scroll', queueLook, { passive: true });
    window.addEventListener('resize', queueLook);
    const setToolVisibility = visible => {
      toolsVisible = visible && !document.hidden;
      agentIntro.classList.toggle('is-tools-visible', toolsVisible && !reducedMotion.matches);
      if (!toolsVisible) pauseLook();
      else queueLook();
    };
    if ('IntersectionObserver' in window) {
      new IntersectionObserver(entries => setToolVisibility(entries[0].isIntersecting)).observe(agentIntro);
    } else setToolVisibility(true);
    document.addEventListener('visibilitychange', () => {
      if (document.hidden) forgetPointer();
      const box = agentIntro.getBoundingClientRect();
      setToolVisibility(box.bottom > 0 && box.top < innerHeight);
    });
    reducedMotion.addEventListener('change', () => { pauseLook(); setToolVisibility(toolsVisible); });
    finePointer.addEventListener('change', () => { pauseLook(); queueLook(); });
  }

  const agentTimeline = document.querySelector('[data-agent-timeline]');
  if (agentTimeline) {
    const steps = Array.from(agentTimeline.querySelectorAll('[data-agent-step]'));
    const markers = steps.map(step => step.querySelector('.a-agent-step-number'));
    const fill = agentTimeline.querySelector('[data-agent-progress]');
    let offsets = [];
    let distance = 1;
    let visible = true;
    let frame = 0;
    const updateProgress = () => {
      frame = 0;
      const top = agentTimeline.getBoundingClientRect().top;
      const readingLine = window.innerHeight * 0.65;
      const progress = Math.max(0, Math.min(1, (readingLine - top - offsets[0]) / distance));
      fill.style.transform = `scaleY(${progress})`;
      steps.forEach((step, index) => step.classList.toggle('is-reached', readingLine >= top + offsets[index]));
    };
    const queueProgress = () => {
      if (visible && !frame) frame = requestAnimationFrame(updateProgress);
    };
    const measureTimeline = () => {
      const top = agentTimeline.getBoundingClientRect().top;
      offsets = markers.map(marker => {
        const box = marker.getBoundingClientRect();
        return box.top + box.height / 2 - top;
      });
      distance = Math.max(1, offsets[offsets.length - 1] - offsets[0]);
      agentTimeline.style.setProperty('--a-track-start', `${offsets[0]}px`);
      agentTimeline.style.setProperty('--a-track-height', `${distance}px`);
      queueProgress();
    };
    measureTimeline();
    if ('ResizeObserver' in window) new ResizeObserver(measureTimeline).observe(agentTimeline);
    if ('IntersectionObserver' in window) {
      const watchTimeline = new IntersectionObserver(entries => {
        visible = entries[0].isIntersecting;
        queueProgress();
      }, { rootMargin: '100px 0px' });
      watchTimeline.observe(agentTimeline);
    }
    window.addEventListener('scroll', queueProgress, { passive: true });
    window.addEventListener('resize', measureTimeline);
    document.fonts.ready.then(measureTimeline);
  }

  // A small guided transcript of commands run against the local demo account.
  // The page never executes shell commands or sends notebook data to AI tools.
  document.querySelectorAll('[data-cli-demo]').forEach(demo => {
    const tabs = Array.from(demo.querySelectorAll('[role="tab"]'));
    const panels = tabs.map(tab => document.getElementById(tab.getAttribute('aria-controls')));
    const select = index => {
      tabs.forEach((tab, i) => {
        const selected = i === index;
        tab.setAttribute('aria-selected', String(selected));
        tab.tabIndex = selected ? 0 : -1;
        panels[i].hidden = !selected;
        byElement.get(panels[i])?.forEach(animation => animation.cancel());
      });
      // Command and real output enter together; controls and terminal frame stay still.
      move(panels[index], 'fastSpatial', 'transform', p => ({ transform: `translateY(${6 * (1 - p)}px)` }));
      move(panels[index], 'fastEffects', 'opacity', p => ({ opacity: p }));
    };
    tabs.forEach((tab, index) => {
      tab.addEventListener('click', () => select(index));
      tab.addEventListener('keydown', event => {
        let next;
        if (['ArrowRight', 'ArrowDown'].includes(event.key)) next = (index + 1) % tabs.length;
        if (['ArrowLeft', 'ArrowUp'].includes(event.key)) next = (index - 1 + tabs.length) % tabs.length;
        if (event.key === 'Home') next = 0;
        if (event.key === 'End') next = tabs.length - 1;
        if (next === undefined) return;
        event.preventDefault();
        select(next);
        tabs[next].focus();
      });
    });
  });

  const tour = document.querySelector('[data-editor-tour]');
  if (tour) {
    const tabs = Array.from(tour.querySelectorAll('[role="tab"]'));
    const options = tour.querySelector('.a-tour-options');
    const panels = tabs.map(tab => document.getElementById(tab.getAttribute('aria-controls')));
    const indicator = document.createElement('span');
    indicator.className = 'a-tour-indicator';
    indicator.setAttribute('aria-hidden', 'true');
    options.prepend(indicator);
    options.classList.add('has-indicator');
    let active = tabs.findIndex(tab => tab.getAttribute('aria-selected') === 'true');
    let positioned = false;

    function positionIndicator(animate) {
      // Capture the current presentation before cancelling a rapid, in-flight switch.
      const before = indicator.getBoundingClientRect();
      byElement.get(indicator)?.get('transform')?.cancel();
      const container = options.getBoundingClientRect();
      const target = tabs[active].getBoundingClientRect();
      Object.assign(indicator.style, {
        left: `${target.left - container.left}px`, top: `${target.top - container.top}px`,
        width: `${target.width}px`, height: `${target.height}px`,
      });
      if (animate && positioned) {
        const x = before.left - target.left;
        const y = before.top - target.top;
        const sx = before.width / target.width;
        const sy = before.height / target.height;
        move(indicator, 'fastSpatial', 'transform', p => ({
          transform: `translate(${x * (1 - p)}px,${y * (1 - p)}px) scale(${sx + (1 - sx) * p},${sy + (1 - sy) * p})`,
        }));
      }
      positioned = true;
    }

    function select(tab, replay = true) {
      const next = tabs.indexOf(tab);
      if (next === active && !replay) return;
      const video = panels[next].querySelector('video');
      if (video) {
        video.pause();
        video.currentTime = 0;
      }
      if (next === active) {
        syncEditorVideos();
        return;
      }
      const direction = next > active ? 1 : -1;
      active = next;
      progressBar?.setAttribute('aria-valuetext', `${tab.querySelector('span').textContent}, ${next + 1} of ${tabs.length}`);
      tabs.forEach((item, index) => {
        const selected = index === active;
        item.setAttribute('aria-selected', String(selected));
        item.tabIndex = selected ? 0 : -1;
        panels[index].hidden = !selected;
        if (!selected) {
          byElement.get(panels[index])?.forEach(animation => animation.cancel());
          panels[index].querySelector('video')?.pause();
        }
      });
      syncEditorVideos();
      positionIndicator(true);
      // Indicator and complete new example respond together; no child stagger or delay.
      move(panels[active], 'spatial', 'transform', p => ({ transform: `translateX(${direction * 12 * (1 - p)}px)` }));
      move(panels[active], 'fastEffects', 'opacity', p => ({ opacity: p }));
    }

    tabs.forEach((tab, index) => {
      tab.addEventListener('click', () => chooseFeature(tab));
      tab.addEventListener('keydown', event => {
        let next;
        if (event.key === 'ArrowRight' || event.key === 'ArrowDown') next = (index + 1) % tabs.length;
        if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') next = (index - 1 + tabs.length) % tabs.length;
        if (event.key === 'Home') next = 0;
        if (event.key === 'End') next = tabs.length - 1;
        if (next === undefined) return;
        event.preventDefault();
        chooseFeature(tabs[next]);
        tabs[next].focus();
      });
    });
    let lastWidth = 0;
    const sync = () => positionIndicator(false);
    new ResizeObserver(entries => {
      const width = entries[0].contentRect.width;
      if (width !== lastWidth) { lastWidth = width; sync(); }
    }).observe(options);
    document.fonts.ready.then(sync);
    sync();

    const section = tour.closest('.a-writing');
    const stage = section.querySelector('.a-wrap');
    const progressBar = section.querySelector('[data-tour-progress]');
    let lastProgress = -1;
    const desktopTour = window.matchMedia('(min-width: 1001px) and (min-height: 700px)');
    let scrollEnabled = false;
    let stepDistance = 0;
    let scrollStart = 0;
    let tourFrame = 0;
    let jumpTarget = null;
    function chooseFeature(tab) {
      select(tab);
      if (!scrollEnabled) return;
      jumpTarget = Math.max(0, scrollStart + tabs.indexOf(tab) * stepDistance + stepDistance * .25);
      window.scrollTo({ top: jumpTarget, behavior: 'smooth' });
    }
    function updateScrollFeature() {
      tourFrame = 0;
      if (!scrollEnabled) return;
      const completion = Math.max(0, Math.min(1, (window.scrollY - scrollStart) / (stepDistance * tabs.length)));
      if (progressBar) {
        progressBar.style.setProperty('--a-tour-progress', String(completion));
        const percent = Math.round(completion * 100);
        if (percent !== lastProgress) {
          progressBar.setAttribute('aria-valuenow', String(percent));
          lastProgress = percent;
        }
      }
      if (jumpTarget !== null) {
        if (Math.abs(window.scrollY - jumpTarget) > 3) return;
        jumpTarget = null;
      }
      const bounds = section.getBoundingClientRect();
      if (bounds.bottom < 0 || bounds.top > innerHeight) return;
      const progress = window.scrollY - scrollStart;
      if (progress < 0) return;
      const next = Math.max(0, Math.min(tabs.length - 1, Math.floor(progress / stepDistance)));
      // A small dead band prevents replaying two clips around a boundary.
      if (next === active + 1 && progress < next * stepDistance + 24) return;
      if (next === active - 1 && progress > active * stepDistance - 24) return;
      select(tabs[next], false);
    }
    function queueScrollFeature() {
      if (scrollEnabled && !tourFrame) tourFrame = requestAnimationFrame(updateScrollFeature);
    }
    function measureScrollTour() {
      scrollEnabled = desktopTour.matches && !reducedMotion.matches;
      section.classList.toggle('is-scroll-tour', scrollEnabled);
      jumpTarget = null;
      if (scrollEnabled) {
        stepDistance = Math.max(560, window.innerHeight * .8);
        const style = getComputedStyle(section);
        const padding = parseFloat(style.paddingTop) + parseFloat(style.paddingBottom);
        section.style.minHeight = `${stage.getBoundingClientRect().height + stepDistance * tabs.length + padding}px`;
        scrollStart = window.scrollY + section.getBoundingClientRect().top + parseFloat(style.paddingTop) - parseFloat(getComputedStyle(stage).top);
      } else {
        section.style.removeProperty('min-height');
      }
      positionIndicator(false);
      queueScrollFeature();
    }
    window.addEventListener('scroll', queueScrollFeature, { passive: true });
    window.addEventListener('resize', measureScrollTour);
    // User input interrupts a button's smooth jump immediately; no scroll capture.
    window.addEventListener('wheel', () => { jumpTarget = null; }, { passive: true });
    window.addEventListener('pointerdown', () => { jumpTarget = null; }, { passive: true });
    window.addEventListener('keydown', event => {
      if (['PageDown', 'PageUp', 'Home', 'End', ' ', 'Escape'].includes(event.key)) jumpTarget = null;
    });
    desktopTour.addEventListener('change', measureScrollTour);
    reducedMotion.addEventListener('change', measureScrollTour);
    document.fonts.ready.then(measureScrollTour);
    requestAnimationFrame(measureScrollTour);
  }

  // Muted inline demos autoplay only in the active, visible panel.
  // Camera easing is encoded into the recordings, so it stays in sync with scroll.
  const demoTheme = window.matchMedia('(prefers-color-scheme: dark)');
  const editorVideos = Array.from(document.querySelectorAll('[data-editor-video]'));
  const visibleVideos = new Set();
  function syncEditorVideos() {
    editorVideos.forEach(video => {
      const playing = visibleVideos.has(video) && !video.closest('[hidden]') &&
        !document.hidden && !reducedMotion.matches;
      video.autoplay = playing;
      if (playing) video.play().catch(() => { /* Keep the poster if autoplay is blocked. */ });
      else video.pause();
    });
  }
  for (const video of editorVideos) {
    // The template deliberately has no poster or playable source: the browser's
    // preload scanner must not request light assets before we know the theme.
    const original = video.querySelector('source').getAttribute('data-src');
    video.muted = true;
    const update = () => {
      const mode = demoTheme.matches ? 'dark' : 'light';
      video.pause();
      video.poster = original.replace(/-light\.mp4(?=\?|$)/, `-${mode}.jpg`);
      video.src = original.replace(/-light\.mp4(?=\?|$)/, `-${mode}.mp4`);
      video.load();
      syncEditorVideos();
    };
    demoTheme.addEventListener('change', update);
    update();
  }
  if (editorVideos.length) {
    const visibility = new IntersectionObserver(entries => {
      entries.forEach(entry => {
        if (entry.isIntersecting && entry.intersectionRatio >= 0.2) visibleVideos.add(entry.target);
        else visibleVideos.delete(entry.target);
      });
      syncEditorVideos();
    }, { threshold: [0, 0.2] });
    editorVideos.forEach(video => visibility.observe(video));
    document.addEventListener('visibilitychange', syncEditorVideos);
    reducedMotion.addEventListener('change', syncEditorVideos);
  }

  const projectFiles = document.querySelector('[data-project-reveal]');
  if (projectFiles && !reducedMotion.matches) {
    // One overlapping wave in reading order; the folder list and section stay still.
    const beats = [
      { delay: 0, distance: 24 },
      { delay: 80, distance: 18 },
      { delay: 140, distance: 12 },
    ];
    projectFiles.classList.add('is-awaiting-reveal');
    const section = projectFiles.closest('section');
    let pendingFrame = 0;
    let revealed = false;
    const stopObserving = () => {
      window.removeEventListener('scroll', scheduleCheck);
      window.removeEventListener('resize', scheduleCheck);
      cancelAnimationFrame(pendingFrame);
      pendingFrame = 0;
    };
    const reveal = () => {
      revealed = true;
      stopObserving();
      projectFiles.classList.remove('is-awaiting-reveal');
      projectFiles.querySelectorAll('article').forEach((card, index) => {
        const beat = beats[index];
        move(card, 'spatial', 'transform', p => ({ transform: `translateY(${beat.distance * (1 - p)}px)` }), beat.delay);
        move(card, 'effects', 'opacity', p => ({ opacity: p }), beat.delay);
      });
    };
    function checkPosition() {
      pendingFrame = 0;
      if (revealed) return;
      const bounds = section.getBoundingClientRect();
      // Start only after the section midpoint reaches the viewport midpoint.
      if (bounds.top + bounds.height / 2 <= window.innerHeight / 2) reveal();
    }
    function scheduleCheck() {
      if (!pendingFrame && !revealed) pendingFrame = requestAnimationFrame(checkPosition);
    }
    window.addEventListener('scroll', scheduleCheck, { passive: true });
    window.addEventListener('resize', scheduleCheck);
    document.fonts.ready.then(scheduleCheck);
    scheduleCheck();
    reducedMotion.addEventListener('change', () => {
      if (reducedMotion.matches) {
        revealed = true;
        stopObserving();
        projectFiles.classList.remove('is-awaiting-reveal');
      }
    });
  }

  // A few quiet scroll entrances share the same Material springs as the file cards.
  // Headings stay still; each list/card/stage moves once, without nested entrances.
  const scrollGroups = Array.from(document.querySelectorAll('[data-scroll-reveal]'));
  if (scrollGroups.length && !reducedMotion.matches && 'IntersectionObserver' in window) {
    const pending = new Map();
    const profiles = {
      list: [{ delay: 0, y: 24 }, { delay: 65, y: 20 }, { delay: 110, y: 16 }],
      cards: [{ delay: 0, y: 28 }, { delay: 90, y: 20 }],
      stage: [{ delay: 0, y: 24, scale: .985 }],
    };
    const reveal = (group, animate = true) => {
      const items = pending.get(group);
      if (!items) return;
      pending.delete(group);
      observer.unobserve(group);
      const beats = profiles[group.dataset.scrollReveal];
      items.forEach((item, index) => {
        item.classList.remove('a-scroll-reveal-pending');
        if (!animate || reducedMotion.matches) return;
        const beat = beats[index] || beats[beats.length - 1];
        move(item, 'spatial', 'transform', p => ({
          transform: `translateY(${beat.y * (1 - p)}px) scale(${(beat.scale || 1) + (1 - (beat.scale || 1)) * p})`,
        }), beat.delay);
        move(item, 'effects', 'opacity', p => ({ opacity: p }), beat.delay);
      });
    };
    const observer = new IntersectionObserver(entries => {
      entries.forEach(entry => {
        if (entry.isIntersecting) reveal(entry.target);
      });
    }, { threshold: .18, rootMargin: '0px 0px -10% 0px' });
    scrollGroups.forEach(group => {
      const items = group.dataset.scrollReveal === 'stage' ? [group] : Array.from(group.children);
      pending.set(group, items);
      items.forEach(item => item.classList.add('a-scroll-reveal-pending'));
      observer.observe(group);
      // Keyboard focus must never wait for a delayed visual entrance.
      group.addEventListener('focusin', () => reveal(group, false), { once: true });
    });
    reducedMotion.addEventListener('change', () => {
      if (reducedMotion.matches) Array.from(pending.keys()).forEach(group => reveal(group, false));
    });
  }

  const cryptoSection = document.querySelector('[data-crypto-section]');
  if (cryptoSection) {
    const texts = Array.from(cryptoSection.querySelectorAll('[data-crypto-text]'), element => {
      const text = element.textContent;
      const original = document.createElement('span');
      original.className = 'a-crypto-original';
      original.textContent = text;
      const visual = document.createElement('span');
      visual.className = 'a-crypto-scrambled';
      visual.setAttribute('aria-hidden', 'true');
      element.replaceChildren(original, visual);
      return { text, visual };
    });
    const alphabet = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789+/';
    const noise = (text, progress) => Array.from(text, (character, index) => {
      if (/\s/.test(character) || index / text.length < progress) return character;
      return alphabet[Math.floor(Math.random() * alphabet.length)];
    }).join('');
    let cryptoFrame = 0;
    let started = false;
    let complete = false;
    let observer;
    const finishScramble = () => {
      cancelAnimationFrame(cryptoFrame);
      cryptoFrame = 0;
      complete = true;
      cryptoSection.classList.remove('is-scrambling');
      cryptoSection.dataset.cryptoState = 'complete';
      texts.forEach(({ visual }) => { visual.textContent = ''; });
      observer?.disconnect();
    };
    const startScramble = () => {
      if (started || complete || reducedMotion.matches) return;
      started = true;
      texts.forEach(({ text, visual }) => { visual.textContent = noise(text, 0); });
      cryptoSection.classList.add('is-scrambling');
      cryptoSection.dataset.cryptoState = 'animating';
      const start = performance.now();
      let lastGlyphFrame = -Infinity;
      const tick = now => {
        const elapsed = now - start;
        // One short burst, then a left-to-right settle. Original text reserves
        // the layout and remains available to assistive technology throughout.
        const progress = Math.min(1, Math.max(0, (elapsed - 300) / 1700));
        if (now - lastGlyphFrame >= 60) {
          texts.forEach(({ text, visual }) => { visual.textContent = noise(text, progress); });
          lastGlyphFrame = now;
        }
        if (elapsed < 2000) cryptoFrame = requestAnimationFrame(tick);
        else finishScramble();
      };
      cryptoFrame = requestAnimationFrame(tick);
    };
    if ('IntersectionObserver' in window && !reducedMotion.matches) {
      observer = new IntersectionObserver(entries => {
        entries.forEach(entry => {
          if (entry.isIntersecting) startScramble();
          else if (started && !complete) finishScramble();
        });
      }, { threshold: 0.25, rootMargin: '0px 0px -64px 0px' });
      observer.observe(cryptoSection.querySelector('.a-crypto-content'));
    }
    cryptoSection.addEventListener('focusin', finishScramble);

    document.addEventListener('visibilitychange', () => {
      if (document.hidden) {
        if (started && !complete) finishScramble();
      }
    });
    reducedMotion.addEventListener('change', () => {
      if (reducedMotion.matches) finishScramble();
    });
  }

  const downloadToast = document.querySelector('[data-download-toast]');
  if (downloadToast) {
    const message = downloadToast.querySelector('[data-toast-message]');
    let dismissTimer;
    let toastTrigger;
    const pauseDismiss = () => clearTimeout(dismissTimer);
    const dismissToast = () => {
      pauseDismiss();
      const restoreFocus = downloadToast.contains(document.activeElement);
      downloadToast.hidden = true;
      message.textContent = '';
      byElement.get(downloadToast)?.forEach(animation => animation.cancel());
      if (restoreFocus) toastTrigger?.focus({ preventScroll: true });
    };
    const scheduleDismiss = () => {
      pauseDismiss();
      if (!downloadToast.matches(':hover, :focus-within')) dismissTimer = setTimeout(dismissToast, 10000);
    };
    document.querySelectorAll('[data-file-preview]').forEach(row => {
      row.addEventListener('click', () => {
        toastTrigger = row;
        const wasHidden = downloadToast.hidden;
        downloadToast.hidden = false;
        message.textContent = "You're one step away from your own file tree.";
        if (wasHidden) {
          move(downloadToast, 'fastSpatial', 'transform', p => ({ transform: `translateY(${16 * (1 - p)}px)` }));
          move(downloadToast, 'effects', 'opacity', p => ({ opacity: p }));
        }
        scheduleDismiss();
      });
    });
    downloadToast.querySelector('[data-toast-dismiss]').addEventListener('click', dismissToast);
    downloadToast.addEventListener('pointerenter', pauseDismiss);
    downloadToast.addEventListener('pointerleave', scheduleDismiss);
    downloadToast.addEventListener('focusin', pauseDismiss);
    downloadToast.addEventListener('focusout', () => requestAnimationFrame(scheduleDismiss));
    document.addEventListener('keydown', event => {
      if (event.key === 'Escape' && !downloadToast.hidden) dismissToast();
    });
  }

  // Keep the landing page open. Only navbar navigation uses the current tab.
  document.querySelectorAll('a[href]').forEach(link => {
    if (link.closest('.a-nav')) {
      link.removeAttribute('target');
      return;
    }
    const url = new URL(link.getAttribute('href'), document.baseURI);
    if (!['http:', 'https:'].includes(url.protocol)) return;
    const internal = url.origin === window.location.origin ||
      ['lockbook.net', 'www.lockbook.net'].includes(url.hostname);
    link.target = '_blank';
    link.relList.add('noopener', 'noreferrer');
    if (!internal) link.relList.add('nofollow');
  });

  document.querySelectorAll('button[data-palette]').forEach(button => {
    button.addEventListener('click', () => {
      document.body.dataset.palette = button.dataset.palette;
      document.querySelectorAll('button[data-palette]').forEach(item => {
        item.setAttribute('aria-pressed', String(item === button));
      });
      document.querySelector('meta[name="theme-color"]').content = getComputedStyle(document.body).getPropertyValue('--a-bg').trim();
    });
  });

  reducedMotion.addEventListener('change', () => {
    if (reducedMotion.matches) running.forEach(animation => animation.cancel());
  });
})();
