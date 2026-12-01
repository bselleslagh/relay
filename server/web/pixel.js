// The app's pixel artwork (Relay/UI/PixelSportsView.swift), drawn on a 32×32 grid.
// Decorative flipbook: eight frames per second, four seconds per sport; a still heart with Reduce Motion.

// 0 clear, 1 ivory, 2 skin, 3 mint, 4 jade, 5 deep teal, 6 amber, 7 shadow.
const PALETTE = [null, "#edf5d9", "#d6c499", "#87e8c2", "#40a687", "#1f5c57", "#ffc26e", "#1c3d40"];

// Swift's rounded() rounds halves away from zero.
const round = (value) => Math.sign(value) * Math.round(Math.abs(value));

class Frame {
  constructor() { this.pixels = new Uint8Array(32 * 32); }
  dot(x, y, ink) { if (x >= 0 && x < 32 && y >= 0 && y < 32) this.pixels[y * 32 + x] = ink; }
  rect(x, y, width, height, ink) {
    for (let row = y; row < y + height; row++) for (let column = x; column < x + width; column++) this.dot(column, row, ink);
  }
  line(a, b, ink, width = 1) {
    const count = Math.max(Math.abs(b[0] - a[0]), Math.abs(b[1] - a[1]));
    const steps = Math.max(1, count);
    for (let step = 0; step <= steps; step++) {
      const t = step / steps;
      const x = round(a[0] + (b[0] - a[0]) * t), y = round(a[1] + (b[1] - a[1]) * t);
      const half = Math.trunc(width / 2);
      this.rect(x - half, y - half, width, width, ink);
    }
  }
  ring(x, y, rx, ry, ink) {
    for (let step = 0; step < 64; step++) {
      const angle = (step * Math.PI) / 32;
      this.dot(x + round(Math.cos(angle) * rx), y + round(Math.sin(angle) * ry), ink);
    }
  }
  head(x, y, helmet = false) {
    this.rect(x - 2, y - 2, 5, 5, 2);
    this.rect(x, y - 1, 3, 3, 1);
    this.rect(x - 2, y - 3, 5, 2, helmet ? 1 : 5);
    if (helmet) this.rect(x - 3, y - 2, 7, 1, 3);
    this.dot(x + 2, y, 5);
    this.rect(x - 1, y + 3, 2, 2, 2);
  }
  shoe(x, y) {
    this.rect(x - 1, y - 1, 3, 2, 1);
    this.rect(x - 1, y + 1, 5, 1, 3);
  }
}

function heart() {
  const rows = [
    "..hhhh...hhhh..", ".hllllh.hllllh.", "hllllllhllllllh",
    "hllwwlllllllllh", "hllwllllllllllh", "hlllllllllllllh",
    ".hlllllllllllh.", "..hlllllllllh..", "...hlllllllh...",
    "....hlllllh....", ".....hlllh.....", "......hlh......", ".......h.......",
  ];
  const art = new Frame();
  rows.forEach((row, y) => [...row].forEach((pixel, x) => {
    if (pixel !== ".") art.rect(1 + x * 2, 3 + y * 2, 2, 2, pixel === "h" ? 4 : pixel === "w" ? 1 : 3);
  }));
  return art;
}

function gym(frame) {
  const art = new Frame();
  const bar = [5, 5, 7, 11, 16, 16, 11, 7][frame];
  art.line([13, 23], [11, 29], 2, 3);
  art.line([18, 23], [20, 29], 2, 3);
  art.shoe(10, 29); art.shoe(20, 29);
  art.rect(12, 21, 8, 4, 5);
  art.rect(12, 16, 8, 7, 4);
  art.rect(13, 16, 6, 6, 3);
  art.line([12, 17], [8, bar + 4], 3, 3);
  art.line([8, bar + 4], [7, bar], 2, 2);
  art.line([19, 17], [23, bar + 4], 4, 3);
  art.line([23, bar + 4], [24, bar], 2, 2);
  art.head(16, 11);
  art.line([3, bar], [28, bar], 1);
  for (const x of [3, 26]) {
    art.rect(x, bar - 3, 3, 7, 5);
    art.rect(x, bar - 3, 1, 7, 3);
    art.rect(x + 1, bar - 4, 1, 9, 4);
  }
  art.rect(1, bar - 1, 2, 3, 6); art.rect(29, bar - 1, 2, 3, 6);
  art.rect(6, bar, 2, 2, 2); art.rect(23, bar, 2, 2, 2);
  return art;
}

function running(frame) {
  const art = new Frame();
  const bob = [0, 0, -1, -1, 0, 0, -1, -1][frame];
  const knees = [[19, 22], [18, 23], [14, 24], [10, 22], [8, 21], [10, 23], [14, 24], [18, 23]];
  const feet = [[16, 27], [21, 28], [17, 29], [7, 27], [4, 24], [8, 26], [13, 29], [18, 28]];
  const far = (frame + 4) % 8;
  art.line([14, 20 + bob], knees[far], 5, 3);
  art.line(knees[far], feet[far], 2, 2);
  art.shoe(...feet[far]);
  const arm = [0, 2, 3, 2, 0, -2, -3, -2][frame];
  art.line([17, 13 + bob], [20 - arm, 17 + bob], 4, 3);
  art.line([20 - arm, 17 + bob], [23 - arm, 14 + bob], 2, 2);
  art.line([17, 12 + bob], [14, 19 + bob], 4, 6);
  art.line([17, 12 + bob], [15, 18 + bob], 3, 4);
  art.line([13, 20 + bob], knees[frame], 2, 3);
  art.line(knees[frame], feet[frame], 2, 2);
  art.line([13, 19 + bob], [16, 21 + bob], 5, 4);
  art.shoe(...feet[frame]);
  art.line([15, 13 + bob], [11 + arm, 16 + bob], 3, 3);
  art.line([11 + arm, 16 + bob], [8 + arm, 13 + bob], 1, 2);
  art.head(19, 7 + bob, true);
  art.rect(21, 5 + bob, 3, 1, 6);
  return art;
}

function cycling(frame) {
  const art = new Frame();
  const angle = (frame * Math.PI) / 4;
  for (const x of [7, 25]) {
    art.ring(x, 24, 6, 6, 4);
    art.ring(x, 24, 5, 5, 7);
    const dx = round(Math.cos(angle) * 4), dy = round(Math.sin(angle) * 4);
    art.line([x - dx, 24 - dy], [x + dx, 24 + dy], 5);
    art.line([x + dy, 24 - dx], [x - dy, 24 + dx], 5);
    art.dot(x, 24, 1);
  }
  art.line([7, 24], [13, 16], 6);
  art.line([13, 16], [17, 24], 6);
  art.line([17, 24], [7, 24], 6);
  art.line([13, 16], [23, 16], 6);
  art.line([23, 16], [17, 24], 6);
  art.line([22, 13], [25, 24], 1);
  art.line([22, 13], [26, 13], 1);
  art.rect(10, 15, 5, 1, 1);
  const pedal = [17 + round(Math.cos(angle) * 3), 23 + round(Math.sin(angle) * 3)];
  const farPedal = [34 - pedal[0], 46 - pedal[1]];
  const knee = [18 + Math.trunc((pedal[0] - 17) / 2), 18];
  art.line([13, 16], [16, 19], 5, 3);
  art.line([16, 19], farPedal, 2, 2);
  art.line([18, 11], [13, 15], 4, 5);
  art.line([18, 10], [14, 13], 3, 3);
  art.line([13, 15], knee, 5, 3);
  art.line(knee, pedal, 2, 2);
  art.line([17, 23], pedal, 1);
  art.rect(pedal[0] - 1, pedal[1], 4, 1, 1);
  art.line([19, 12], [21, 15], 3, 2);
  art.line([21, 15], [25, 14], 1, 2);
  art.head(21, 7, true);
  art.rect(21, 4, 2, 1, 6);
  return art;
}

function tennis(frame) {
  const art = new Frame();
  const hands = [[22, 18], [23, 16], [22, 13], [19, 10], [16, 10], [17, 13], [19, 16], [21, 18]];
  const racket = [[27, 16], [28, 12], [25, 7], [21, 4], [13, 5], [13, 9], [22, 12], [26, 16]];
  const bob = frame === 2 || frame === 3 ? -1 : 0;
  const [rx, ry] = racket[frame];
  art.line([12, 22], [8, 28], 2, 3);
  art.line([16, 22], [20, 28], 2, 3);
  art.shoe(7, 29); art.shoe(20, 29);
  art.rect(10, 20, 9, 4, 1);
  art.line([14, 14 + bob], [14, 20], 4, 7);
  art.line([14, 14 + bob], [14, 19], 3, 5);
  art.line([11, 15 + bob], [7, 18], 3, 3);
  art.line([7, 18], [5, 15], 1, 2);
  art.line([17, 15 + bob], [19, 18 + bob], 4, 3);
  art.line([19, 18 + bob], hands[frame], 2, 2);
  art.line(hands[frame], racket[frame], 6);
  art.ring(rx, ry, 3, 4, 1);
  art.line([rx, ry - 2], [rx, ry + 2], 4);
  art.line([rx - 2, ry], [rx + 2, ry], 4);
  art.head(14, 9 + bob);
  art.rect(12, 7 + bob, 5, 1, 1);
  const ball = [[29, 4], [29, 7], [28, 10], [29, 6], [30, 3], [30, 3], [30, 3], [30, 3]][frame];
  art.rect(ball[0], ball[1], 2, 2, 6);
  return art;
}

const HEART = heart();
// Rasterized once, not recalculated on animation ticks.
const FLIPBOOKS = [gym, running, cycling, tennis].map((sport) => Array.from({ length: 8 }, (_, frame) => sport(frame)));

function draw(canvas, frame) {
  const size = canvas.getBoundingClientRect().width || 32;
  const ratio = window.devicePixelRatio || 1;
  // Whole device pixels per cell keep every pixel the same size.
  const cell = Math.max(1, Math.floor((size * ratio) / 32));
  if (canvas.width !== cell * 32) {
    canvas.width = canvas.height = cell * 32;
  }
  const context = canvas.getContext("2d");
  context.clearRect(0, 0, canvas.width, canvas.height);
  for (let index = 0; index < frame.pixels.length; index++) {
    const ink = frame.pixels[index];
    if (!ink) continue;
    context.fillStyle = PALETTE[ink];
    context.fillRect((index % 32) * cell, Math.floor(index / 32) * cell, cell, cell);
  }
}

const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)");

export function drawHeart(canvas) {
  draw(canvas, HEART);
}

// Animates while visible and the page is shown; returns nothing, cleans itself up when the canvas leaves the DOM.
export function animateSports(canvas) {
  if (reduceMotion.matches) {
    drawHeart(canvas);
    return;
  }
  const started = performance.now();
  let visible = true;
  let last = -1;
  const observer = new IntersectionObserver(([entry]) => { visible = entry.isIntersecting; });
  observer.observe(canvas);
  const tick = (now) => {
    if (!canvas.isConnected) {
      observer.disconnect();
      return;
    }
    const frameIndex = Math.floor(((now - started) / 1000) * 8);
    if (visible && !document.hidden && frameIndex !== last) {
      last = frameIndex;
      const sport = FLIPBOOKS[Math.floor(frameIndex / 32) % FLIPBOOKS.length];
      draw(canvas, sport[frameIndex % 8]);
    }
    requestAnimationFrame(tick);
  };
  draw(canvas, FLIPBOOKS[0][0]);
  requestAnimationFrame(tick);
}
