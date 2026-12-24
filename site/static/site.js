(() => {
  const d = document;
  const root = d.documentElement;
  const q = new URLSearchParams(location.search);
  const capture = q.has("capture");
  const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches && !capture;
  if (capture) root.classList.add("capture");
  const base = root.dataset.base || "/ingot/";
  const clamp = (v, a, b) => Math.max(a, Math.min(b, v));

  const top = d.querySelector(".top");
  const onTop = () => top && top.classList.toggle("solid", window.scrollY > 12);
  onTop();
  window.addEventListener("scroll", onTop, { passive: true });

  const once = (els, cls, margin) => {
    if (!els.length) return;
    if (!("IntersectionObserver" in window)) {
      els.forEach((e) => e.classList.add(cls));
      return;
    }
    const io = new IntersectionObserver(
      (es) => {
        es.forEach((e) => {
          if (e.isIntersecting) {
            e.target.classList.add(cls);
            io.unobserve(e.target);
          }
        });
      },
      { rootMargin: margin || "0px 0px -12% 0px" }
    );
    els.forEach((e) => io.observe(e));
  };
  once([...d.querySelectorAll(".reveal")], "in");
  once([...d.querySelectorAll(".sizes")], "in", "0px 0px -20% 0px");

  const stage = d.querySelector(".stage");
  let ingot = null;
  let cooling = stage && stage.dataset.mode === "forge" ? 0 : 1;
  const coolImg = stage && stage.querySelector(".cool");
  const setCooling = (c) => {
    cooling = c;
    if (ingot) ingot.setCooling(c);
    if (coolImg) coolImg.style.opacity = String(clamp((c - 0.35) / 0.6, 0, 1));
  };

  const runEl = d.getElementById("run");
  const replay = d.querySelector(".replay");
  let player = null;
  if (runEl && replay) {
    const run = JSON.parse(runEl.textContent);
    const bar = replay.querySelector(".bar");
    const lbls = replay.querySelectorAll(".lbl");
    const sub = replay.querySelector(".sub");
    const clock = replay.querySelector(".clock");
    const again = replay.querySelector("button");
    const total = run.segments[run.segments.length - 1].end;
    const hms = (s) => {
      s = Math.floor(s);
      return [Math.floor(s / 3600), Math.floor(s / 60) % 60, s % 60].map((v) => String(v).padStart(2, "0")).join(":");
    };
    let lastText = "";
    const show = (t) => {
      let seg = run.segments[0];
      for (const s of run.segments) if (t >= s.start) seg = s;
      const f = seg.end > seg.start ? clamp((t - seg.start) / (seg.end - seg.start), 0, 1) : 1;
      const real = seg.real0 + (seg.real1 - seg.real0) * f;
      let text, p, color, busy = false, subText = seg.sub || "";
      if (seg.kind === "ready") {
        text = "READY"; p = 0; color = "var(--heat)";
      } else if (seg.kind === "done") {
        text = "DONE · EVERY BYTE VERIFIED"; p = 1; color = "var(--good)";
      } else if (seg.kind === "busy") {
        text = seg.label; p = 0; busy = true; color = "var(--heat)";
      } else {
        const pct = seg.p0 + (seg.p1 - seg.p0) * f;
        p = pct / 100;
        text = `${seg.label}: ${pct.toFixed(1)}%`;
        color = seg.kind === "verify" ? "var(--good)" : "var(--heat)";
        if (seg.samples) {
          let smp = null;
          for (const s of seg.samples) if (pct >= s.pct) smp = s;
          if (smp) subText = smp.text;
        }
      }
      bar.style.setProperty("--p", p.toFixed(4));
      bar.style.setProperty("--c", color);
      bar.classList.toggle("busy", busy);
      if (text !== lastText) {
        lbls.forEach((l) => (l.textContent = text));
        bar.dataset.l = text;
        lastText = text;
      }
      if (sub.textContent !== subText) sub.textContent = subText;
      const ck = hms(real);
      if (clock.textContent !== ck) clock.textContent = ck;
      const cool = seg.cool0 + (seg.cool1 - seg.cool0) * f;
      setCooling(cool);
    };
    let t0 = 0, raf = 0, vt = 0;
    const frame = (now) => {
      raf = 0;
      const t = (now - t0) / 1000;
      show(t);
      if (t < total) raf = requestAnimationFrame(frame);
    };
    const play = (delay) => {
      if (raf) cancelAnimationFrame(raf);
      if (capture) {
        vt = 0;
        show(0);
        return;
      }
      t0 = performance.now() + (delay || 0);
      show(0);
      raf = requestAnimationFrame(frame);
    };
    player = {
      play,
      step(dt) {
        vt += dt;
        show(vt);
      },
      end() {
        show(total + 1);
      },
    };
    if (reduce) {
      player.end();
    } else if (stage && stage.dataset.mode === "forge") {
      play(900);
    } else if ("IntersectionObserver" in window) {
      player.end();
      const io = new IntersectionObserver((es) => {
        if (es[0].isIntersecting) {
          io.disconnect();
          play(300);
        }
      }, { rootMargin: "0px 0px -15% 0px" });
      io.observe(replay);
    } else {
      player.end();
    }
    if (again) {
      again.addEventListener("click", () => {
        if (ingot) ingot.jump(stage.dataset.mode === "forge" ? 0 : 1);
        play(0);
      });
    }
  } else if (stage) {
    setCooling(1);
  }

  if (stage) {
    const canvas = stage.querySelector("canvas");
    const pose = stage.dataset.pose ? JSON.parse(stage.dataset.pose) : {};
    const boot = () => {
      if (reduce && !capture) return;
      const conn = navigator.connection;
      if (conn && (conn.saveData || /2g/.test(conn.effectiveType || ""))) return;
      import(base + "ingot.js")
        .then((m) => {
          if (!capture && m.probe() !== "ok") return;
          const k = m.mount(canvas, { pose, cooling, preserve: capture });
          if (!k) return;
          k.ready
            .then(() => {
              ingot = k;
              k.jump(cooling);
              if (capture) {
                window.__ingot = k;
              } else {
                k.start();
              }
              requestAnimationFrame(() => stage.classList.add("live"));
            })
            .catch(() => {});
        })
        .catch(() => {});
    };
    if (capture) {
      boot();
    } else {
      const later = () => ("requestIdleCallback" in window ? requestIdleCallback(boot, { timeout: 1500 }) : setTimeout(boot, 300));
      if (d.readyState === "complete") later();
      else window.addEventListener("load", later, { once: true });
    }
  }

  if (capture) {
    window.__advance = (dt) => {
      if (player) player.step(dt);
      if (ingot) ingot.step(dt);
    };
    window.__ready = () => !!ingot;
  }

  const tour = d.querySelector(".tour");
  if (tour) {
    const shot = tour.querySelector(".shot");
    const ring = tour.querySelector(".ring");
    const imgs = [...shot.querySelectorAll("img")];
    const steps = [...tour.querySelectorAll(".step")];
    const activate = (s) => {
      steps.forEach((x) => x.classList.toggle("on", x === s));
      const r = (s.dataset.ring || "").split(",").map(Number);
      if (r.length === 4) {
        ring.style.setProperty("--x", r[0] + "%");
        ring.style.setProperty("--y", r[1] + "%");
        ring.style.setProperty("--w", r[2] + "%");
        ring.style.setProperty("--h", r[3] + "%");
      }
      const k = s.dataset.shot || imgs[0].dataset.k;
      imgs.forEach((im, i) => {
        if (i > 0) im.classList.toggle("on", im.dataset.k === k);
      });
    };
    activate(steps[0]);
    if ("IntersectionObserver" in window) {
      const io = new IntersectionObserver(
        (es) => {
          es.forEach((e) => {
            if (e.isIntersecting) activate(e.target);
          });
        },
        { rootMargin: "-45% 0px -45% 0px" }
      );
      steps.forEach((s) => io.observe(s));
    }
    if (!reduce && window.matchMedia("(hover: hover)").matches) {
      shot.addEventListener("pointermove", (e) => {
        const b = shot.getBoundingClientRect();
        const x = (e.clientX - b.left) / b.width - 0.5;
        const y = (e.clientY - b.top) / b.height - 0.5;
        shot.style.setProperty("--ry", (x * 7).toFixed(2) + "deg");
        shot.style.setProperty("--rx", (-y * 5).toFixed(2) + "deg");
      });
      shot.addEventListener("pointerleave", () => {
        shot.style.setProperty("--ry", "0deg");
        shot.style.setProperty("--rx", "0deg");
      });
    }
  }

  d.querySelectorAll(".wipe").forEach((w) => {
    const input = w.querySelector("input");
    const set = (v) => w.style.setProperty("--x", v + "%");
    let touched = false;
    input.addEventListener("input", () => {
      touched = true;
      set(input.value);
    });
    set(input.value);
    if (reduce || !("IntersectionObserver" in window)) return;
    const io = new IntersectionObserver((es) => {
      if (!es[0].isIntersecting) return;
      io.disconnect();
      const from = 94, to = 50, dur = 1800;
      const s = performance.now();
      const tick = (now) => {
        if (touched) return;
        const f = clamp((now - s) / dur, 0, 1);
        const e = 1 - Math.pow(1 - f, 3);
        const v = from + (to - from) * e;
        input.value = String(Math.round(v));
        set(v.toFixed(2));
        if (f < 1) requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    }, { rootMargin: "0px 0px -30% 0px" });
    io.observe(w);
  });

  const guard = d.querySelector(".guard");
  if (guard) {
    const checks = [...guard.querySelectorAll("li.check")];
    const marks = checks.map((c) => Number(c.dataset.at));
    let on = false, raf = 0;
    const upd = () => {
      raf = 0;
      const r = guard.getBoundingClientRect();
      const vh = window.innerHeight;
      const g = reduce ? 1 : clamp((vh * 0.8 - r.top) / (vh * 0.55), 0, 1);
      guard.style.setProperty("--g", g.toFixed(4));
      checks.forEach((c, i) => c.classList.toggle("on", g >= marks[i] - 0.001));
    };
    const req = () => {
      if (on && !raf) raf = requestAnimationFrame(upd);
    };
    if ("IntersectionObserver" in window) {
      new IntersectionObserver((es) => {
        on = es[0].isIntersecting;
        req();
      }).observe(guard);
    }
    window.addEventListener("scroll", req, { passive: true });
    upd();
  }

  d.querySelectorAll(".copy").forEach((b) => {
    b.addEventListener("click", () => {
      const pre = b.closest(".cmd").querySelector("pre");
      const txt = pre.textContent.trim();
      const done = () => {
        b.textContent = "Copied";
        b.classList.add("done");
        setTimeout(() => {
          b.textContent = "Copy";
          b.classList.remove("done");
        }, 1600);
      };
      if (navigator.clipboard) navigator.clipboard.writeText(txt).then(done, () => {});
    });
  });

  d.querySelectorAll(".faq details").forEach((det) => {
    const sum = det.querySelector("summary");
    const ans = det.querySelector(".ans");
    sum.addEventListener("click", (e) => {
      if (reduce || !ans.animate) return;
      e.preventDefault();
      if (det.open) {
        const h = ans.offsetHeight;
        const a = ans.animate([{ height: h + "px", opacity: 1 }, { height: "0px", opacity: 0 }], { duration: 260, easing: "cubic-bezier(.22,.61,.36,1)" });
        a.onfinish = () => (det.open = false);
      } else {
        det.open = true;
        const h = ans.offsetHeight;
        ans.animate([{ height: "0px", opacity: 0 }, { height: h + "px", opacity: 1 }], { duration: 300, easing: "cubic-bezier(.22,.61,.36,1)" });
      }
    });
  });
})();
