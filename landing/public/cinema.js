/* ==========================================================================
   AIShot Landing — 4-Act Movie Director + Canvas Energy Engine + Interactive Lab
   ========================================================================== */

(() => {
  "use strict";

  const ACT_DURATION_MS = [6500, 7800, 8200, 7200]; // Acts 1..4
  const TOTAL_MS = ACT_DURATION_MS.reduce((a, b) => a + b, 0);

  const stage = document.getElementById("cinemaStage");
  const canvas = document.getElementById("energyCanvas");
  const ctx = canvas ? canvas.getContext("2d") : null;

  const actIndicator = document.getElementById("actIndicator");
  const timelineProgress = document.getElementById("timelineProgress");
  const playPauseBtn = document.getElementById("playPauseBtn");
  const replayBtn = document.getElementById("replayBtn");
  const speedToggleBtn = document.getElementById("speedToggleBtn");
  const chapterBtns = Array.from(document.querySelectorAll(".chapter-btn"));

  // Stage actors
  const targetWord = document.getElementById("movieTargetWord");
  const dragBox = document.getElementById("movieDragBox");
  const cropBox = document.getElementById("movieCropBox");
  const reticle = document.getElementById("movieReticle");
  const daemonHub = document.getElementById("movieDaemonHub");
  const popup = document.getElementById("moviePopup");
  const popupModelBadge = document.getElementById("popupModelBadge");
  const popupCtxChip = document.getElementById("popupCtxChip");
  const popupContent = document.getElementById("moviePopupContent");
  const providerPopover = document.getElementById("movieProviderPopover");
  const providerRows = Array.from(document.querySelectorAll("#movieProviderList .prov-row"));
  const screenshotDock = document.getElementById("movieScreenshotDock");
  const aiToggle = document.getElementById("movieAIToggle");
  const captureOrb = document.getElementById("movieCaptureOrb");
  const dockProviderText = document.getElementById("dockProviderText");
  const dockModelText = document.getElementById("dockModelText");
  const dockBoltBtn = document.getElementById("dockBoltBtn");
  const dockHint = document.getElementById("movieDockHint");
  const keycap = document.getElementById("movieKeycap");
  const keySub = document.getElementById("movieKeySub");
  const keyCaption = document.getElementById("movieKeyCaption");
  const cursor = document.getElementById("movieCursor");
  const cursorRipple = document.getElementById("cursorRipple");
  const subtitle = document.getElementById("movieSubtitle");

  // --------------------------------------------------------------------------
  // Canvas Particle + Energy Conduit Engine
  // --------------------------------------------------------------------------
  const particles = [];
  const waves = [];
  const beams = [];

  function resizeCanvas() {
    if (!canvas || !stage) return;
    const rect = stage.getBoundingClientRect();
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    canvas.width = Math.max(1, Math.floor(rect.width * dpr));
    canvas.height = Math.max(1, Math.floor(rect.height * dpr));
    if (ctx) ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  }

  function relCenter(el) {
    if (!el || !stage) return { x: 400, y: 260 };
    const sr = stage.getBoundingClientRect();
    const er = el.getBoundingClientRect();
    return {
      x: er.left - sr.left + er.width / 2,
      y: er.top - sr.top + er.height / 2,
    };
  }

  function spawnWave(x, y, color, maxR = 140) {
    waves.push({ x, y, r: 6, maxR, alpha: 0.95, color });
  }

  function spawnBurst(x, y, color, count = 18) {
    for (let i = 0; i < count; i++) {
      const ang = (Math.PI * 2 * i) / count + Math.random() * 0.4;
      const spd = 1.4 + Math.random() * 3.4;
      particles.push({
        x,
        y,
        vx: Math.cos(ang) * spd,
        vy: Math.sin(ang) * spd,
        life: 1,
        decay: 0.02 + Math.random() * 0.02,
        r: 1.8 + Math.random() * 2.2,
        color,
      });
    }
  }

  function addBeam(fromFn, toFn, color, durationMs = 2400) {
    beams.push({
      fromFn,
      toFn,
      color,
      born: performance.now(),
      durationMs,
    });
  }

  function drawQuadraticBeam(x1, y1, x2, y2, color, tNorm, alpha) {
    if (!ctx) return;
    const cx = (x1 + x2) / 2;
    const cy = Math.min(y1, y2) - 46;

    ctx.save();
    ctx.strokeStyle = color;
    ctx.globalAlpha = 0.32 * alpha;
    ctx.lineWidth = 2.2;
    ctx.shadowBlur = 16;
    ctx.shadowColor = color;
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.quadraticCurveTo(cx, cy, x2, y2);
    ctx.stroke();

    // Moving photon packet along curve
    for (let k = 0; k < 2; k++) {
      const u = (tNorm * 2.2 + k * 0.5) % 1;
      const inv = 1 - u;
      const px = inv * inv * x1 + 2 * inv * u * cx + u * u * x2;
      const py = inv * inv * y1 + 2 * inv * u * cy + u * u * y2;

      ctx.globalAlpha = 0.95 * alpha;
      ctx.fillStyle = "#ffffff";
      ctx.shadowBlur = 18;
      ctx.shadowColor = color;
      ctx.beginPath();
      ctx.arc(px, py, 3.6, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.restore();
  }

  let ambientTimer = 0;
  function renderEnergyFrame(now) {
    if (!ctx || !stage) return;
    const sr = stage.getBoundingClientRect();
    ctx.clearRect(0, 0, sr.width, sr.height);

    // Subtle ambient photon drift
    ambientTimer += 1;
    if (ambientTimer % 8 === 0 && particles.length < 70) {
      particles.push({
        x: Math.random() * sr.width,
        y: sr.height - 20,
        vx: (Math.random() - 0.5) * 0.4,
        vy: -0.6 - Math.random() * 0.8,
        life: 0.7,
        decay: 0.008,
        r: 1.2 + Math.random() * 1.4,
        color: Math.random() > 0.35 ? "#62a0ea" : "#f6d32d",
      });
    }

    // Active Bezier energy beams
    for (let i = beams.length - 1; i >= 0; i--) {
      const b = beams[i];
      const age = now - b.born;
      if (age >= b.durationMs) {
        beams.splice(i, 1);
        continue;
      }
      const p1 = b.fromFn();
      const p2 = b.toFn();
      const progress = age / b.durationMs;
      const fade = progress < 0.15 ? progress / 0.15 : progress > 0.8 ? (1 - progress) / 0.2 : 1;
      drawQuadraticBeam(p1.x, p1.y, p2.x, p2.y, b.color, progress, Math.max(0, fade));
    }

    // Shockwave rings
    for (let i = waves.length - 1; i >= 0; i--) {
      const w = waves[i];
      w.r += (w.maxR - w.r) * 0.12 + 1.8;
      w.alpha -= 0.026;
      if (w.alpha <= 0 || w.r >= w.maxR) {
        waves.splice(i, 1);
        continue;
      }
      ctx.save();
      ctx.strokeStyle = w.color;
      ctx.globalAlpha = Math.max(0, w.alpha);
      ctx.lineWidth = 2;
      ctx.shadowBlur = 18;
      ctx.shadowColor = w.color;
      ctx.beginPath();
      ctx.arc(w.x, w.y, w.r, 0, Math.PI * 2);
      ctx.stroke();
      ctx.restore();
    }

    // Particles
    for (let i = particles.length - 1; i >= 0; i--) {
      const p = particles[i];
      p.x += p.vx;
      p.y += p.vy;
      p.life -= p.decay;
      if (p.life <= 0) {
        particles.splice(i, 1);
        continue;
      }
      ctx.save();
      ctx.fillStyle = p.color;
      ctx.globalAlpha = p.life;
      ctx.shadowBlur = 10;
      ctx.shadowColor = p.color;
      ctx.beginPath();
      ctx.arc(p.x, p.y, p.r, 0, Math.PI * 2);
      ctx.fill();
      ctx.restore();
    }

    requestAnimationFrame(renderEnergyFrame);
  }

  // --------------------------------------------------------------------------
  // 4-Act Movie Choreography
  // --------------------------------------------------------------------------
  let playing = true;
  let speedMult = 1;
  let elapsedMs = 0;
  let lastFrameTs = performance.now();
  let lastAct = 0;
  let firedMilestones = new Set();

  function triggerCursorRipple(xPct, yPct, color = "#f6d32d") {
    if (!cursor || !cursorRipple || !stage) return;
    cursor.style.left = xPct;
    cursor.style.top = yPct;
    cursorRipple.classList.remove("boom");
    void cursorRipple.offsetWidth;
    cursorRipple.classList.add("boom");

    const sr = stage.getBoundingClientRect();
    const px = (parseFloat(xPct) / 100) * sr.width;
    const py = (parseFloat(yPct) / 100) * sr.height;
    spawnWave(px, py, color, 88);
    spawnBurst(px, py, color, 14);
  }

  function clearStageStates() {
    dragBox?.classList.remove("visible");
    cropBox?.classList.remove("visible");
    reticle?.classList.remove("locked");
    daemonHub?.classList.remove("active");
    popup?.classList.remove("visible");
    providerPopover?.classList.remove("visible");
    keycap?.classList.remove("pressed");
  }

  function renderPopupAct2() {
    if (!popupContent) return;
    popupModelBadge.textContent = "claude-sonnet-4";
    popupCtxChip.textContent = "Dual-Image + PDF p.14";
    popupContent.innerHTML = `
      <div class="popup-card">
        <h4>Cross-Entropy Loss — Distillation Context</h4>
        <p>Clicked term in <code>Attention_Scaling_Laws.pdf</code> measures token divergence between student <strong>p<sub>θ</sub></strong> and temperature-scaled teacher <strong>q</strong>.</p>
      </div>
      <div class="popup-card">
        <svg class="popup-svg-draw" viewBox="0 0 340 82" width="100%" height="82">
          <rect x="6" y="10" width="92" height="58" rx="8" fill="#13151b" stroke="#62a0ea" stroke-width="1.6"/>
          <text x="52" y="36" fill="#eef1f7" font-size="10" text-anchor="middle">Teacher P</text>
          <text x="52" y="52" fill="#99c1f1" font-size="9" text-anchor="middle">T = 2.0 logits</text>
          <path d="M102 39 L136 39" stroke="#f6d32d" stroke-width="2" fill="none"/>
          <rect x="140" y="10" width="94" height="58" rx="8" fill="#13151b" stroke="#ff7b72" stroke-width="1.6"/>
          <text x="187" y="36" fill="#eef1f7" font-size="10" text-anchor="middle">H(P, Q)</text>
          <text x="187" y="52" fill="#ff9c96" font-size="9" text-anchor="middle">-Σ p log q</text>
          <path d="M238 39 L266 39" stroke="#57e389" stroke-width="2" fill="none"/>
          <rect x="270" y="16" width="64" height="46" rx="8" fill="#13151b" stroke="#57e389" stroke-width="1.6"/>
          <text x="302" y="43" fill="#57e389" font-size="10" text-anchor="middle">∇θ Step</text>
        </svg>
      </div>
    `;
  }

  function renderPopupAct3(copied = false) {
    if (!popupContent) return;
    popupModelBadge.textContent = "OpenCode · gpt-5-codex";
    popupCtxChip.textContent = "⚡ Auto-Sent · engine.py";
    popupContent.innerHTML = `
      <div class="popup-card">
        <h4>Bottleneck Diagnosed (Line 136)</h4>
        <p><code>pool.map()</code> blocks sequentially if one remote endpoint stalls. Submit futures with <code>as_completed(timeout=2.0)</code>.</p>
      </div>
      <div class="popup-code-box">
        <div class="popup-code-head">
          <span>python · suggested fix</span>
          <span class="${copied ? "popup-copy-ok" : ""}">${copied ? "Copied ✓" : "Copy"}</span>
        </div>
        <code>futs = [pool.submit(probe_one, c) for c in configs]<br>for f in as_completed(futs, timeout=2.0): ...</code>
      </div>
    `;
  }

  function setActVisual(act, localMs) {
    if (!stage) return;
    stage.setAttribute("data-act", String(act));

    chapterBtns.forEach((btn) => {
      const isMatch = Number(btn.dataset.act) === act;
      btn.classList.toggle("active", isMatch);
      btn.setAttribute("aria-selected", String(isMatch));
    });

    const m = (key, fn) => {
      const id = `${act}:${key}`;
      if (!firedMilestones.has(id)) {
        firedMilestones.add(id);
        fn();
      }
    };

    if (act === 1) {
      actIndicator.textContent = "Act 1 · Zero-lag PrtScr";
      m("init", () => {
        clearStageStates();
        stage.setAttribute("data-stage-frozen", "false");
        screenshotDock?.classList.remove("visible");
        aiToggle?.classList.remove("active");
        captureOrb?.classList.remove("ai-charged");
        dockProviderText.textContent = "OpenCode";
        dockModelText.textContent = "claude-sonnet-4";
        keySub.textContent = "READY";
        keyCaption.textContent = "Waiting for PrtScr…";
        subtitle.innerHTML = "Working across a dense PDF &amp; code editor. Tap <strong>PrtScr</strong> once for native GNOME screenshot — or twice (&le;500 ms) for AI Shot.";
        cursor.style.left = "72%";
        cursor.style.top = "62%";
      });

      if (localMs > 900) {
        m("tap1", () => {
          keycap?.classList.add("pressed");
          keySub.textContent = "TAP 1";
          keyCaption.textContent = "Native Screenshot UI (0 ms)";
          stage.setAttribute("data-stage-frozen", "true");
          screenshotDock?.classList.add("visible");
          const kp = relCenter(keycap);
          spawnWave(kp.x, kp.y, "#99c1f1", 95);
        });
      }
      if (localMs > 1650 && localMs < 2000) {
        keycap?.classList.remove("pressed");
      }
      if (localMs > 2200) {
        m("tap2", () => {
          keycap?.classList.add("pressed");
          keySub.textContent = "TAP ×2!";
          keyCaption.textContent = "290 ms ≤ 500 ms · AI SHOT ON";
          aiToggle?.classList.add("active");
          captureOrb?.classList.add("ai-charged");
          dockBoltBtn?.classList.add("active");
          dockHint.textContent = "AI Shot on · click a word or drag a region";
          subtitle.innerHTML = "<strong>290 ms double-tap</strong> detected! GNOME’s frozen Wayland texture turns electric cobalt — zero portal lag.";

          const kp = relCenter(keycap);
          const dk = relCenter(screenshotDock);
          spawnWave(kp.x, kp.y, "#f6d32d", 170);
          spawnBurst(kp.x, kp.y, "#f6d32d", 24);
          addBeam(() => relCenter(keycap), () => relCenter(aiToggle), "#f6d32d", 2600);
          addBeam(() => relCenter(aiToggle), () => ({ x: dk.x, y: dk.y - 10 }), "#3584e4", 2600);
        });
      }
      if (localMs > 3000) {
        keycap?.classList.remove("pressed");
      }
    } else if (act === 2) {
      actIndicator.textContent = "Act 2 · Word reticle";
      m("init", () => {
        clearStageStates();
        stage.setAttribute("data-stage-frozen", "true");
        screenshotDock?.classList.add("visible");
        aiToggle?.classList.add("active");
        captureOrb?.classList.add("ai-charged");
        keySub.textContent = "1-CLICK";
        keyCaption.textContent = "Single-click word locks reticle";
        subtitle.innerHTML = "Move over any term in a PDF or IDE and <strong>single-click once</strong> — no tedious box dragging required.";
        cursor.style.left = "22%";
        cursor.style.top = "26%";
      });

      if (localMs > 1200) {
        m("clickword", () => {
          const sr = stage.getBoundingClientRect();
          const wr = targetWord ? targetWord.getBoundingClientRect() : null;
          const xPct = wr ? `${(((wr.left - sr.left) + wr.width / 2) / sr.width) * 100}%` : "23%";
          const yPct = wr ? `${(((wr.top - sr.top) + wr.height / 2) / sr.height) * 100}%` : "25%";
          if (reticle && wr) {
            reticle.style.left = `${(wr.left - sr.left) + wr.width / 2}px`;
            reticle.style.top = `${(wr.top - sr.top) + wr.height / 2}px`;
          }
          triggerCursorRipple(xPct, yPct, "#ff443a");
          reticle?.classList.add("locked");
          cropBox?.classList.add("visible");
          daemonHub?.classList.add("active");
          subtitle.innerHTML = "<strong>#FF443A Reticle locked!</strong> Dispatches <code>full.png</code> + <code>crop.png</code> + <code>/proc/4812/fd</code> PDF p.14 + FTS5 memory simultaneously.";

          addBeam(() => relCenter(targetWord), () => relCenter(daemonHub), "#ff443a", 3400);
          addBeam(() => relCenter(document.getElementById("mockWinPdf")), () => relCenter(daemonHub), "#57e389", 3400);
          addBeam(() => relCenter(captureOrb), () => relCenter(daemonHub), "#62a0ea", 3400);
        });
      }

      if (localMs > 3200) {
        m("popup", () => {
          renderPopupAct2();
          popup?.classList.add("visible");
          addBeam(() => relCenter(daemonHub), () => relCenter(popup), "#62a0ea", 3200);
          subtitle.innerHTML = "Pinned <strong>GTK4 WebKit 6.0</strong> HUD opens beside your selection, streaming HTML cards and an inline SVG diagram.";
        });
      }
    } else if (act === 3) {
      actIndicator.textContent = "Act 3 · Auto-send";
      m("init", () => {
        clearStageStates();
        stage.setAttribute("data-stage-frozen", "true");
        screenshotDock?.classList.add("visible");
        aiToggle?.classList.add("active");
        captureOrb?.classList.add("ai-charged");
        keySub.textContent = "⚡ BOLT";
        keyCaption.textContent = "Auto-send on mouse release";
        cursor.style.left = "56%";
        cursor.style.top = "24%";
        subtitle.innerHTML = "Drag across a stack trace or function with <strong>⚡ Instant Auto-Send</strong> active — releasing the mouse fires immediately.";
      });

      if (localMs > 1000) {
        m("drag", () => {
          dragBox?.classList.add("visible");
          cursor.style.left = "88%";
          cursor.style.top = "36%";
        });
      }

      if (localMs > 2300) {
        m("release", () => {
          triggerCursorRipple("88%", "36%", "#f6d32d");
          daemonHub?.classList.add("active");
          addBeam(() => relCenter(dragBox), () => relCenter(daemonHub), "#f6d32d", 2800);
          subtitle.innerHTML = "<strong>⚡ Sent on release!</strong> Zero extra clicks. Hold <code>Shift</code> only if you want to pause and fine-tune bounds.";
        });
      }

      if (localMs > 3400) {
        m("stream", () => {
          renderPopupAct3(false);
          popup?.classList.add("visible");
          addBeam(() => relCenter(daemonHub), () => relCenter(popup), "#f6d32d", 3200);
        });
      }

      if (localMs > 5800) {
        m("copied", () => {
          renderPopupAct3(true);
          const pr = relCenter(popup);
          spawnBurst(pr.x + 80, pr.y + 40, "#57e389", 14);
        });
      }
    } else if (act === 4) {
      actIndicator.textContent = "Act 4 · Providers";
      m("init", () => {
        clearStageStates();
        stage.setAttribute("data-stage-frozen", "true");
        screenshotDock?.classList.add("visible");
        aiToggle?.classList.add("active");
        captureOrb?.classList.add("ai-charged");
        providerPopover?.classList.add("visible");
        keySub.textContent = "SECRET-1";
        keyCaption.textContent = "Keys sealed in GNOME Keyring";
        cursor.style.left = "42%";
        cursor.style.top = "66%";
        subtitle.innerHTML = "One-click auto-discovery for <strong>OpenCode</strong>, <strong>Antigravity (agy)</strong>, <strong>Claude</strong>, <strong>Codex</strong>, <strong>Ollama</strong>, and <strong>OpenAI-compatible APIs</strong>.";
      });

      const cycleIdx = Math.min(providerRows.length - 1, Math.floor(localMs / 1100));
      const pNames = ["OpenCode", "Antigravity", "Claude", "Codex", "Ollama", "Gemini / OpenAI"];
      const mNames = ["claude-sonnet-4", "gemini-2.5-pro", "claude-opus-4", "gpt-5-codex", "qwen2.5-vl:7b", "gpt-4.1-mini"];

      providerRows.forEach((row, idx) => row.classList.toggle("active", idx === cycleIdx));
      dockProviderText.textContent = pNames[cycleIdx] || "OpenCode";
      dockModelText.textContent = mNames[cycleIdx] || "claude-sonnet-4";

      m(`switch-${cycleIdx}`, () => {
        const rr = relCenter(providerRows[cycleIdx]);
        spawnWave(rr.x, rr.y, "#57e389", 64);
        addBeam(() => relCenter(providerRows[cycleIdx]), () => relCenter(captureOrb), "#57e389", 1000);
      });
    }
  }

  function tickFilm(now) {
    const dt = now - lastFrameTs;
    lastFrameTs = now;

    if (playing) {
      elapsedMs = (elapsedMs + dt * speedMult) % TOTAL_MS;
    }

    let acc = 0;
    let act = 1;
    let localMs = elapsedMs;
    for (let i = 0; i < ACT_DURATION_MS.length; i++) {
      if (elapsedMs < acc + ACT_DURATION_MS[i]) {
        act = i + 1;
        localMs = elapsedMs - acc;
        break;
      }
      acc += ACT_DURATION_MS[i];
    }

    if (act !== lastAct) {
      // Clear milestone keys belonging to previous loops when restarting Act 1 or jumping
      for (const k of Array.from(firedMilestones)) {
        if (k.startsWith(`${act}:`)) firedMilestones.delete(k);
      }
      lastAct = act;
    }

    setActVisual(act, localMs);

    if (timelineProgress) {
      timelineProgress.style.width = `${((elapsedMs / TOTAL_MS) * 100).toFixed(2)}%`;
    }

    requestAnimationFrame(tickFilm);
  }

  function jumpToAct(targetAct) {
    let acc = 0;
    for (let i = 0; i < targetAct - 1; i++) acc += ACT_DURATION_MS[i];
    firedMilestones.clear();
    lastAct = 0;
    elapsedMs = acc + 40;
  }

  playPauseBtn?.addEventListener("click", () => {
    playing = !playing;
    playPauseBtn.textContent = playing ? "Pause" : "Play";
  });

  replayBtn?.addEventListener("click", () => {
    playing = true;
    playPauseBtn.textContent = "Pause";
    jumpToAct(1);
  });

  speedToggleBtn?.addEventListener("click", () => {
    speedMult = speedMult === 1 ? 1.5 : speedMult === 1.5 ? 2 : 1;
    speedToggleBtn.textContent = `${speedMult.toFixed(1)}×`;
  });

  chapterBtns.forEach((btn) => {
    btn.addEventListener("click", () => {
      const act = Number(btn.dataset.act || "1");
      jumpToAct(act);
    });
  });

  // --------------------------------------------------------------------------
  // Interactive Lab 01: Single vs Double PrtScr Timing Simulator
  // --------------------------------------------------------------------------
  const labPrtScrBtn = document.getElementById("labPrtScrBtn");
  const labDirectBtn = document.getElementById("labDirectBtn");
  const labHistoryBtn = document.getElementById("labHistoryBtn");
  const tapDeltaReadout = document.getElementById("tapDeltaReadout");
  const triggerStatePanel = document.getElementById("triggerStatePanel");
  const triggerStateTitle = document.getElementById("triggerStateTitle");
  const triggerStateDesc = document.getElementById("triggerStateDesc");

  let lastLabTapTs = 0;
  let singleTapTimeout = 0;

  labPrtScrBtn?.addEventListener("click", () => {
    const now = performance.now();
    const delta = lastLabTapTs ? Math.round(now - lastLabTapTs) : 9999;
    lastLabTapTs = now;

    if (singleTapTimeout) {
      clearTimeout(singleTapTimeout);
      singleTapTimeout = 0;
    }

    if (delta <= 500) {
      tapDeltaReadout.textContent = `${delta} ms ≤ 500 ms · AI SHOT!`;
      tapDeltaReadout.classList.add("ai-hit");
      triggerStatePanel.setAttribute("data-mode", "ai");
      triggerStateTitle.textContent = "⚡ Double-Tap Detected → AI Shot Mode Engaged!";
      triggerStateDesc.textContent =
        "GNOME’s frozen Wayland stage switches to AI Shot instantaneously (provider + model pills + ⚡ auto-send active).";
      lastLabTapTs = 0;
    } else {
      tapDeltaReadout.textContent = "1× Tap · Tap again <500ms";
      tapDeltaReadout.classList.remove("ai-hit");
      triggerStatePanel.setAttribute("data-mode", "native");
      triggerStateTitle.textContent = "Single PrtScr → Standard GNOME Screenshot / Cast UI";
      triggerStateDesc.textContent =
        "Your normal screenshot workflow stays intact at 0 ms delay — or click PrtScr again within 500 ms to switch to AI Shot.";
      singleTapTimeout = window.setTimeout(() => {
        if (triggerStatePanel.getAttribute("data-mode") === "native") {
          tapDeltaReadout.textContent = "0 ms · NATIVE SHOT";
        }
      }, 520);
    }
  });

  labDirectBtn?.addEventListener("click", () => {
    tapDeltaReadout.textContent = "<Super><Shift>A";
    tapDeltaReadout.classList.add("ai-hit");
    triggerStatePanel.setAttribute("data-mode", "ai");
    triggerStateTitle.textContent = "Direct AI Shot Shortcut Triggered";
    triggerStateDesc.textContent =
      "Opens GNOME’s Screenshot UI straight into AI Shot selection mode with your last active provider & model pre-warmed.";
  });

  labHistoryBtn?.addEventListener("click", () => {
    tapDeltaReadout.textContent = "<Super><Shift>H";
    tapDeltaReadout.classList.remove("ai-hit");
    triggerStatePanel.setAttribute("data-mode", "history");
    triggerStateTitle.textContent = "SQLite WAL + FTS5 History Window";
    triggerStateDesc.textContent =
      "Instantly searches every captured thumbnail, prompt, SVG diagram, and multi-turn conversation stored locally in ~/.local/share/aishot/history.db.";
  });

  // --------------------------------------------------------------------------
  // Interactive Lab 02: Click-Any-Word Reticle + Dual-Image X-Ray
  // --------------------------------------------------------------------------
  const labDocSurface = document.getElementById("labDocSurface");
  const labReticleOverlay = document.getElementById("labReticleOverlay");
  const xrayFullMarker = document.getElementById("xrayFullMarker");
  const xrayCropWord = document.getElementById("xrayCropWord");
  const xraySlicePath = document.getElementById("xraySlicePath");
  const xraySliceAnswer = document.getElementById("xraySliceAnswer");
  const labTabs = Array.from(document.querySelectorAll(".lab-tab"));

  const DOC_SAMPLES = {
    pdf: {
      path: "/proc/4812/fd/19 → Attention_Scaling_Laws.pdf (Page 14)",
      html: `
        <p style="margin:0 0 10px;color:#fff;font-weight:700;">Section 4.1 · KV-Cache Quantization Bounds</p>
        <p style="margin:0;">
          When compressing attention keys to 4-bit integers, outliers in early layers skew uniform scaling unless mitigated by
          <span class="clickable-token" data-key="hadamard">Hadamard Rotation</span>.
          We observe that applying an orthogonal transform keeps
          <span class="clickable-token" data-key="perplexity">Perplexity Delta</span>
          under 0.04 while shrinking VRAM footprint by
          <span class="clickable-token" data-key="compression">3.8× Memory Ratio</span>.
        </p>
      `,
      tokens: {
        hadamard: {
          label: "Hadamard Rotation",
          ans: "Orthogonal matrix transform (H·x) spreads extreme channel outlier magnitudes evenly across dimensions before INT4 quantization — preventing single-channel clipping.",
        },
        perplexity: {
          label: "Perplexity Delta",
          ans: "exp(Δ Cross-Entropy) stays below +0.04 on WikiText-2, confirming nearly lossless reasoning fidelity vs. FP16 baseline.",
        },
        compression: {
          label: "3.8× Memory Ratio",
          ans: "Reduces a 32 GB FP16 KV cache down to ~8.4 GB, allowing 4× longer context windows on consumer GPUs.",
        },
      },
    },
    code: {
      path: "/proc/9214/fd/7 → daemon/memory.py (Lines 85–97)",
      html: `
        <pre style="margin:0;font-size:0.78rem;line-height:1.65;white-space:pre-wrap;color:#cfd8e6;">bm25 = float(row.get("bm25_score") or 0.0)
rel = <span class="clickable-token" data-key="bm25">min(1.0, max(0.0, -bm25 / 8.0))</span>
recency = <span class="clickable-token" data-key="decay">math.exp(-age_days / 30.0)</span>
score = 0.50*rel + 0.28*recency + <span class="clickable-token" data-key="freq">0.22*freq_boost</span></pre>
      `,
      tokens: {
        bm25: {
          label: "BM25 Normalization",
          ans: "SQLite FTS5 returns negative BM25 scores (more negative = stronger match). Dividing -bm25 by 8.0 clamps lexical relevance cleanly into [0, 1].",
        },
        decay: {
          label: "Exponential Decay",
          ans: "30-day half-life exponential decay prioritizes active projects without erasing older foundational preferences.",
        },
        freq: {
          label: "Frequency Boost",
          ans: "log1p(access_count) scales repeatedly useful memories gently while avoiding runaway feedback loops.",
        },
      },
    },
    terminal: {
      path: "/proc/10482/cwd → Wayland Journal / D-Bus Trace",
      html: `
        <pre style="margin:0;font-size:0.77rem;line-height:1.65;white-space:pre-wrap;color:#cfd8e6;">[dbus] Method <span class="clickable-token" data-key="dbus">io.github.aishot.Daemon.TriggerAIShot</span>
[warn] <span class="clickable-token" data-key="webkit">gir1.2-webkit-6.0</span> not found — fallback active
[info] <span class="clickable-token" data-key="keyring">Secret-1 Keyring</span> unlocked provider openai-default</pre>
      `,
      tokens: {
        dbus: {
          label: "D-Bus TriggerAIShot",
          ans: "Async D-Bus handoff passes full.png, crop.png, and window PIDs from GNOME Shell JS to the persistent GTK4 daemon in ~1.2 ms.",
        },
        webkit: {
          label: "gir1.2-webkit-6.0",
          ans: "Install WebKit 6.0 GObject introspection bindings (`sudo apt install gir1.2-webkit-6.0`) for full interactive HTML + inline SVG cards.",
        },
        keyring: {
          label: "Secret-1 Keyring",
          ans: "API keys are never written to plain-text JSON or SQLite — stored exclusively in GNOME Keyring via libsecret.",
        },
      },
    },
  };

  let currentDocTab = "pdf";

  function selectLabToken(tokenEl) {
    if (!tokenEl || !labDocSurface) return;
    const key = tokenEl.dataset.key;
    const sample = DOC_SAMPLES[currentDocTab];
    const meta = sample?.tokens[key];
    if (!meta) return;

    labDocSurface.querySelectorAll(".clickable-token").forEach((el) => el.classList.remove("selected"));
    tokenEl.classList.add("selected");

    const sr = labDocSurface.getBoundingClientRect();
    const tr = tokenEl.getBoundingClientRect();
    const cx = tr.left - sr.left + tr.width / 2;
    const cy = tr.top - sr.top + tr.height / 2;

    if (labReticleOverlay) {
      labReticleOverlay.style.left = `${cx}px`;
      labReticleOverlay.style.top = `${cy}px`;
      labReticleOverlay.classList.add("active");
    }

    if (xrayFullMarker) {
      const px = Math.max(8, Math.min(82, (cx / Math.max(1, sr.width)) * 100 - 6));
      const py = Math.max(12, Math.min(72, (cy / Math.max(1, sr.height)) * 100 - 8));
      xrayFullMarker.style.left = `${px}%`;
      xrayFullMarker.style.top = `${py}%`;
    }

    if (xrayCropWord) xrayCropWord.textContent = meta.label;
    if (xraySlicePath) xraySlicePath.textContent = sample.path;
    if (xraySliceAnswer) xraySliceAnswer.textContent = meta.ans;
  }

  function renderLabTab(tabKey) {
    currentDocTab = tabKey;
    const sample = DOC_SAMPLES[tabKey];
    if (!labDocSurface || !sample) return;

    labDocSurface.innerHTML = `${sample.html}<div class="lab-reticle-overlay" id="labReticleOverlayInner" aria-hidden="true"><span class="lab-crosshair-ring"></span></div>`;
    const overlay = document.getElementById("labReticleOverlayInner");

    const tokens = Array.from(labDocSurface.querySelectorAll(".clickable-token"));
    tokens.forEach((tok) => {
      tok.addEventListener("click", () => {
        const sr = labDocSurface.getBoundingClientRect();
        const tr = tok.getBoundingClientRect();
        if (overlay) {
          overlay.style.left = `${tr.left - sr.left + tr.width / 2}px`;
          overlay.style.top = `${tr.top - sr.top + tr.height / 2}px`;
          overlay.classList.add("active");
        }
        selectLabToken(tok);
      });
    });

    if (tokens[0]) {
      requestAnimationFrame(() => tokens[0].click());
    }
  }

  labTabs.forEach((btn) => {
    btn.addEventListener("click", () => {
      labTabs.forEach((b) => b.classList.remove("active"));
      btn.classList.add("active");
      renderLabTab(btn.dataset.docTab || "pdf");
    });
  });

  // --------------------------------------------------------------------------
  // OLED Accent Switcher, Copy Buttons & Cross-Platform Waitlist
  // --------------------------------------------------------------------------
  document.querySelectorAll("[data-accent-pick]").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll("[data-accent-pick]").forEach((b) => b.classList.remove("active"));
      btn.classList.add("active");
      document.documentElement.setAttribute("data-accent", btn.dataset.accentPick || "cobalt");
    });
  });

  function copyWithFeedback(btn, text, origLabel) {
    if (!btn) return;
    navigator.clipboard?.writeText(text).then(() => {
      btn.textContent = "Copied ✓";
      setTimeout(() => {
        btn.textContent = origLabel;
      }, 1800);
    }).catch(() => {
      btn.textContent = origLabel;
    });
  }

  document.getElementById("copyInstallBtn")?.addEventListener("click", (e) => {
    copyWithFeedback(
      e.currentTarget,
      "git clone https://github.com/yosantosh/aishot.git\ncd aishot\n./scripts/install.sh",
      "Copy"
    );
  });

  document.getElementById("copyEmailBtn")?.addEventListener("click", (e) => {
    copyWithFeedback(e.currentTarget, "santosh@shotai.tech", "Copy Email");
  });

  // Waitlist platform chips & card pickers
  const waitlistChips = Array.from(document.querySelectorAll("#waitlistChips .wl-chip"));
  const waitlistForm = document.getElementById("waitlistForm");
  const waitlistEmail = document.getElementById("waitlistEmail");
  const waitlistFeedback = document.getElementById("waitlistFeedback");

  waitlistChips.forEach((chip) => {
    chip.addEventListener("click", () => chip.classList.toggle("active"));
  });

  document.querySelectorAll(".plat-notify-pick").forEach((btn) => {
    btn.addEventListener("click", () => {
      const targetOS = btn.dataset.platform;
      waitlistChips.forEach((chip) => {
        if (chip.dataset.os === targetOS) chip.classList.add("active");
      });
      document.getElementById("waitlistCard")?.scrollIntoView({ behavior: "smooth", block: "center" });
      waitlistEmail?.focus();
    });
  });

  waitlistForm?.addEventListener("submit", (e) => {
    e.preventDefault();
    const email = (waitlistEmail?.value || "").trim();
    const selected = waitlistChips.filter((c) => c.classList.contains("active")).map((c) => c.dataset.os);
    const platformsList = selected.length ? selected.join(", ") : "Windows, macOS, iOS, Android";
    const subject = encodeURIComponent(`AIShot Early Access Request (${platformsList})`);
    const body = encodeURIComponent(
      `Hi Santosh,\n\nPlease notify me when AIShot launches for: ${platformsList}.\nMy email: ${email}\n`
    );
    const mailtoHref = `mailto:santosh@shotai.tech?subject=${subject}&body=${body}`;

    if (waitlistFeedback) {
      waitlistFeedback.textContent = "";
      waitlistFeedback.append("Queued ");
      const strongEmail = document.createElement("strong");
      strongEmail.textContent = email;
      waitlistFeedback.append(strongEmail, " for ");
      const strongPlat = document.createElement("strong");
      strongPlat.textContent = platformsList;
      waitlistFeedback.append(strongPlat, ". ");
      const link = document.createElement("a");
      link.href = mailtoHref;
      link.textContent = "Send direct note to santosh@shotai.tech →";
      link.style.color = "#78aeff";
      link.style.textDecoration = "underline";
      waitlistFeedback.append(link);
    }
    waitlistForm.reset();
  });

  // --------------------------------------------------------------------------
  // Boot
  // --------------------------------------------------------------------------
  window.addEventListener("resize", resizeCanvas);
  resizeCanvas();
  renderLabTab("pdf");

  const startActParam = Number(new URLSearchParams(window.location.search).get("act") || "0");
  if (startActParam >= 1 && startActParam <= 4) {
    jumpToAct(startActParam);
    elapsedMs += startActParam === 4 ? 1400 : 3800; // jump cleanly inside peak action
  }

  requestAnimationFrame(renderEnergyFrame);
  requestAnimationFrame(tickFilm);
})();
