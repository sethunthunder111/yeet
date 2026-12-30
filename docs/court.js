"use strict";
// The ball on the first screen. You can throw it: it glides on, slows down and stops, and never bounces.
(() => {
  const court = document.getElementById("court"), ball = court.querySelector(".ball"), shade = court.querySelector(".shade"), hint = court.querySelector(".hint");
  const calm = matchMedia("(prefers-reduced-motion:reduce)"), tall = matchMedia("(max-width:760px)");
  ball.hidden = shade.hidden = false;

  // Places on the court, as a share of its width and height.
  const rest = () => tall.matches ? [[0.9375, 0.41], [0.9375, 0.957]] : [[0.055, 0.875], [0.945, 0.875]];
  let at = rest()[0], side = 0, fly = 0, moving = false, held = null, spin = 0;

  const box = () => ({ w: court.clientWidth, h: court.clientHeight, b: ball.offsetWidth });
  const clamp = (v, a, z) => Math.max(a, Math.min(z, v));
  const over = (p) => (tall.matches ? p[1] : p[0]) > 0.5 ? 1 : 0;

  function put(lift = 0) {
    const { w, h, b } = box(), x = at[0] * w - b / 2, y = at[1] * h - b / 2;
    shade.style.transform = `translate(${x + 7 + lift * 46}px,${y + 8 + lift * 58}px) scale(${1 + lift * 0.5})`;
    shade.style.opacity = 1 - lift * 0.55;
    ball.style.transform = `translate(${x}px,${y - lift * 26}px) scale(${1 + lift * 1.05}) rotate(${spin}deg)`;
    const left = at[0] > 0.6 && tall.matches || at[0] > 0.8;
    hint.style.transform = left ? `translate(${x - 12}px,${y + b / 2}px) translate(-100%,-50%)` : `translate(${x + b + 12}px,${y + b / 2}px) translate(0,-50%)`;
  }

  function go(to, ms, then) {
    cancelAnimationFrame(fly); hint.classList.add("off");
    const from = at, crosses = over(from) !== over(to), far = Math.hypot(to[0] - from[0], to[1] - from[1]), turn = spin;
    side = over(to);
    if (calm.matches) { at = to; put(); then?.(); return; }
    let start; moving = true;
    const step = (now) => {
      start ??= now;
      const p = clamp((now - start) / ms, 0, 1), e = 1 - (1 - p) ** 3;
      at = [from[0] + (to[0] - from[0]) * e, from[1] + (to[1] - from[1]) * e];
      spin = turn + (to[0] - from[0] || 0.4) * 520 * e;
      put(Math.sin(Math.PI * e) * (crosses ? 1 : Math.min(0.3, far * 0.6)));
      if (p < 1) fly = requestAnimationFrame(step); else { moving = false; then?.(); }
    };
    fly = requestAnimationFrame(step);
  }

  const pos = (e) => { const r = court.getBoundingClientRect(); return [(e.clientX - r.left - 4) / court.clientWidth, (e.clientY - r.top - 4) / court.clientHeight]; };
  ball.addEventListener("pointerdown", (e) => {
    if (e.button) return;
    cancelAnimationFrame(fly); moving = false; ready(); hint.classList.add("off");
    const p = pos(e); held = { off: [at[0] - p[0], at[1] - p[1]], from: at, trail: [[e.timeStamp, at]] };
    ball.setPointerCapture(e.pointerId); put(0.18);
  });
  ball.addEventListener("pointermove", (e) => {
    if (!held) return;
    const p = pos(e);
    at = [clamp(p[0] + held.off[0], 0.02, 0.98), clamp(p[1] + held.off[1], 0.03, 0.97)];
    held.trail.push([e.timeStamp, at]);
    while (held.trail.length > 2 && e.timeStamp - held.trail[0][0] > 90) held.trail.shift();
    put(0.18);
  });
  const let_go = (e) => {
    if (!held) return;
    const { trail, from } = held; held = null;
    const [t0, a] = trail[0], dt = Math.max(16, e.timeStamp - t0), { w, h } = box();
    const v = [(at[0] - a[0]) / dt, (at[1] - a[1]) / dt], moved = Math.hypot((at[0] - from[0]) * w, (at[1] - from[1]) * h);
    if (moved < 6) return go(rest()[1 - side], 1250); // a plain press
    // Where it would come to rest on its own, kept inside the lines.
    const to = [clamp(at[0] + v[0] * 420, 0.05, 0.95), clamp(at[1] + v[1] * 420, 0.09, 0.91)];
    if (Math.abs((tall.matches ? to[1] : to[0]) - 0.5) < 0.05) to[tall.matches ? 1 : 0] = over(to) ? 0.56 : 0.44;
    go(to, clamp(500 + Math.hypot((to[0] - at[0]) * w, (to[1] - at[1]) * h) * 1.1, 500, 1500));
  };
  ball.addEventListener("pointerup", let_go);
  ball.addEventListener("pointercancel", let_go);
  ball.addEventListener("click", (e) => { if (e.detail === 0) { ready(); go(rest()[1 - side], 1250); } }); // keyboard

  const settle = () => { if (!held && !moving) { at = rest()[side]; put(); } };
  new ResizeObserver(settle).observe(court);

  // Once, on the way in: the words get copied, the ball takes them over, they land.
  let timers = [];
  function ready() { timers.forEach(clearTimeout); court.classList.remove("wait"); court.querySelector(".from").classList.remove("picked"); }
  put();
  if (calm.matches || document.hidden || scrollY > 200) { hint.classList.remove("off"); return; }
  court.classList.add("wait");
  const after = (ms, f) => timers.push(setTimeout(f, ms));
  document.fonts.ready.then(() => {
    after(350, () => court.querySelector(".from").classList.add("picked"));
    after(900, () => go(rest()[1], 1250, () => { ready(); hint.classList.remove("off"); }));
    after(1650, () => court.classList.remove("wait"));
  });
  after(4000, ready);
})();
