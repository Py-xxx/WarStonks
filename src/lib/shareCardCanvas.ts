// Draws the Portfolio share card (`shareCard.ts` decides what it says) onto a canvas, as a PNG.
//
// Drawn directly rather than rendered from the DOM (user, 2026-12-16): no dependency, web fonts
// can't go missing in a foreignObject round trip, and the dialog's preview IS the PNG that gets
// pasted. Colours are read from `index.css` at draw time, so the card follows the tokens like
// every component does; nothing here names a hex.
//
// The look is the app's: the frame on `bg-base`, one raised object (`surface-raised`: the
// elevated → panel sheen, a `line-strong` frame), the chart in a recessed well, Inter only,
// green for profit and blue for the cumulative line, as on the P&L page.

import { shareChartPoints, type ShareCardContent, type ShareTone } from './shareCard.ts';

/** Logical size; drawn at `SCALE`× so it stays sharp when Discord shows it full size. */
export const SHARE_CARD_WIDTH = 640;
const SCALE = 2;

const FRAME = 16; // bg-base margin around the raised object
const PAD = 24; // inside the object
const RADIUS = 16; // --radius-xl, a card
const WELL_RADIUS = 10; // --radius-md, concentric with the card at 6px

interface Palette {
  base: string;
  panel: string;
  elevated: string;
  well: string;
  lineStrong: string;
  lineSubtle: string;
  ink: string;
  inkSoft: string;
  inkDim: string;
  green: string;
  red: string;
  blue: string;
}

function readPalette(): Palette {
  const style = getComputedStyle(document.documentElement);
  const token = (name: string) => style.getPropertyValue(`--color-${name}`).trim();
  return {
    base: token('bg-base'),
    panel: token('bg-panel'),
    elevated: token('bg-elevated'),
    well: token('well'),
    lineStrong: token('line-strong'),
    lineSubtle: token('line-subtle'),
    ink: token('ink'),
    inkSoft: token('ink-soft'),
    inkDim: token('ink-dim'),
    green: token('accent-green'),
    red: token('accent-red'),
    blue: token('accent-blue'),
  };
}

const FONT_FAMILY = '"Inter", "Noto Sans SC", system-ui, sans-serif';
const font = (weight: number, size: number) => `${weight} ${size}px ${FONT_FAMILY}`;

/** Inter comes from a stylesheet; a canvas draws in a fallback face unless it has loaded. */
export async function loadShareCardFonts(): Promise<void> {
  if (typeof document === 'undefined' || !document.fonts) return;
  await Promise.all(
    [font(400, 13), font(500, 14), font(600, 14), font(700, 44)].map((spec) =>
      document.fonts.load(spec).catch(() => []),
    ),
  );
}

function toneColor(tone: ShareTone, palette: Palette): string {
  return tone === 'green' ? palette.green : tone === 'red' ? palette.red : palette.ink;
}

function roundRect(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number) {
  ctx.beginPath();
  ctx.roundRect(x, y, w, h, r);
}

/** Cuts `text` with an ellipsis so it fits `maxWidth` in the current font. */
function fitText(ctx: CanvasRenderingContext2D, text: string, maxWidth: number): string {
  if (ctx.measureText(text).width <= maxWidth) return text;
  let end = text.length;
  while (end > 0 && ctx.measureText(`${text.slice(0, end)}…`).width > maxWidth) end -= 1;
  return `${text.slice(0, end).trimEnd()}…`;
}

// Vertical layout, top of the object = 0.
const HEADER_Y = PAD + 14; // baseline of the wordmark and period
const HERO_LABEL_Y = 74;
const HERO_VALUE_Y = 122;
const HERO_STATS_Y = 150;
const HERO_BOTTOM = 172;
const FLIPS_TITLE_GAP = 30; // divider → section title baseline
const FLIP_ROW = 28;
const FOOTER_GAP = 34; // last content → footer baseline

/** Logical height for this content: the flips section only takes room when it has rows. */
export function shareCardHeight(content: ShareCardContent): number {
  const flipsHeight = content.flips.length > 0 ? 16 + FLIPS_TITLE_GAP + content.flips.length * FLIP_ROW : 0;
  return FRAME * 2 + HERO_BOTTOM + flipsHeight + FOOTER_GAP + PAD - 8;
}

/** Draws the card into `canvas`, resizing it. Call `loadShareCardFonts` first. */
export function drawShareCard(canvas: HTMLCanvasElement, content: ShareCardContent): void {
  const width = SHARE_CARD_WIDTH;
  const height = shareCardHeight(content);
  canvas.width = width * SCALE;
  canvas.height = height * SCALE;
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  ctx.setTransform(SCALE, 0, 0, SCALE, 0, 0);
  const palette = readPalette();

  // The app frame, then the raised object on it.
  ctx.fillStyle = palette.base;
  ctx.fillRect(0, 0, width, height);
  const ox = FRAME;
  const oy = FRAME;
  const ow = width - FRAME * 2;
  const oh = height - FRAME * 2;
  const sheen = ctx.createLinearGradient(0, oy, 0, oy + oh);
  sheen.addColorStop(0, palette.elevated);
  sheen.addColorStop(1, palette.panel);
  roundRect(ctx, ox, oy, ow, oh, RADIUS);
  ctx.fillStyle = sheen;
  ctx.fill();
  ctx.lineWidth = 1;
  ctx.strokeStyle = palette.lineStrong;
  roundRect(ctx, ox + 0.5, oy + 0.5, ow - 1, oh - 1, RADIUS);
  ctx.stroke();

  const left = ox + PAD;
  const right = ox + ow - PAD;
  const top = oy;
  ctx.textBaseline = 'alphabetic';

  // Header: the top bar's wordmark (13/600 there, a step up here) and the period.
  ctx.textAlign = 'left';
  ctx.font = font(600, 15);
  ctx.fillStyle = palette.ink;
  ctx.fillText('WarStonks', left, top + HEADER_Y);
  ctx.textAlign = 'right';
  ctx.font = font(500, 13);
  ctx.fillStyle = palette.inkDim;
  ctx.fillText(content.periodLabel, right, top + HEADER_Y);

  // Chart well on the right, beside the headline.
  const wellWidth = 236;
  const wellX = right - wellWidth;
  const wellY = top + 58;
  const wellHeight = HERO_BOTTOM - 58;
  const points = shareChartPoints(content.chart, {
    x: wellX + 12,
    y: wellY + 14,
    width: wellWidth - 24,
    height: wellHeight - 28,
  });
  const textMaxWidth = (points.length > 0 ? wellX - 24 : right) - left;
  if (points.length > 0) {
    roundRect(ctx, wellX, wellY, wellWidth, wellHeight, WELL_RADIUS);
    ctx.fillStyle = palette.well;
    ctx.fill();

    const floor = wellY + wellHeight - 14;
    ctx.beginPath();
    ctx.moveTo(points[0].x, floor);
    for (const point of points) ctx.lineTo(point.x, point.y);
    ctx.lineTo(points[points.length - 1].x, floor);
    ctx.closePath();
    ctx.globalAlpha = 0.14;
    ctx.fillStyle = palette.blue;
    ctx.fill();
    ctx.globalAlpha = 1;

    ctx.beginPath();
    points.forEach((point, index) => (index === 0 ? ctx.moveTo(point.x, point.y) : ctx.lineTo(point.x, point.y)));
    ctx.lineWidth = 2.5;
    ctx.lineJoin = 'round';
    ctx.lineCap = 'round';
    ctx.strokeStyle = palette.blue;
    ctx.stroke();

    const last = points[points.length - 1];
    ctx.beginPath();
    ctx.arc(last.x, last.y, 4, 0, Math.PI * 2);
    ctx.fillStyle = palette.blue;
    ctx.fill();
  }

  // Headline: label, the one big figure, the stats line.
  ctx.textAlign = 'left';
  ctx.font = font(500, 13);
  ctx.fillStyle = palette.inkDim;
  ctx.fillText(fitText(ctx, content.headlineLabel, textMaxWidth), left, top + HERO_LABEL_Y);
  ctx.font = font(700, 44);
  ctx.fillStyle = toneColor(content.headlineTone, palette);
  ctx.fillText(fitText(ctx, content.headlineValue, textMaxWidth), left, top + HERO_VALUE_Y);
  ctx.font = font(400, 13);
  ctx.fillStyle = palette.inkSoft;
  ctx.fillText(fitText(ctx, content.stats, textMaxWidth), left, top + HERO_STATS_Y);

  let y = top + HERO_BOTTOM;
  if (content.flips.length > 0) {
    y += 16;
    ctx.fillStyle = palette.lineSubtle;
    ctx.fillRect(left, y, right - left, 1);
    y += FLIPS_TITLE_GAP;
    ctx.font = font(500, 13);
    ctx.fillStyle = palette.inkDim;
    ctx.textAlign = 'left';
    ctx.fillText(content.flipsTitle, left, y);
    if (content.flipsCaption) {
      ctx.textAlign = 'right';
      ctx.fillText(content.flipsCaption, right, y);
    }
    for (const flip of content.flips) {
      y += FLIP_ROW;
      ctx.font = font(600, 14);
      ctx.textAlign = 'right';
      const valueWidth = flip.value ? ctx.measureText(flip.value).width : 0;
      if (flip.value) {
        ctx.fillStyle = toneColor(flip.tone, palette);
        ctx.fillText(flip.value, right, y);
      }
      ctx.font = font(500, 14);
      ctx.textAlign = 'left';
      ctx.fillStyle = palette.ink;
      ctx.fillText(fitText(ctx, flip.label, right - left - valueWidth - 24), left, y);
    }
  }

  // Footer: who and as of when.
  y += FOOTER_GAP;
  ctx.font = font(400, 12);
  ctx.fillStyle = palette.inkDim;
  if (content.footerName) {
    ctx.textAlign = 'left';
    ctx.fillText(fitText(ctx, content.footerName, (right - left) / 2), left, y);
  }
  ctx.textAlign = 'right';
  ctx.fillText(content.footerDate, right, y);
}

/** The canvas as a PNG blob. */
export function shareCardBlob(canvas: HTMLCanvasElement): Promise<Blob> {
  return new Promise((resolve, reject) => {
    canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error('Could not encode the card'))), 'image/png');
  });
}

/**
 * Puts the PNG on the clipboard with the web Clipboard API (WebView2 is Chromium; no plugin
 * permission or Rust change). Takes the blob as a promise so the write starts inside the click.
 */
export async function copyShareCard(blob: Blob | Promise<Blob>): Promise<void> {
  if (typeof ClipboardItem === 'undefined' || !navigator.clipboard?.write) {
    throw new Error('Clipboard images are not supported here');
  }
  await navigator.clipboard.write([new ClipboardItem({ 'image/png': blob })]);
}
