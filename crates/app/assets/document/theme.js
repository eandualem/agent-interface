// Draws an HTML document in the app's theme. The host evaluates this file at
// document start and again whenever the theme changes, with the theme's
// colours in place of the palette placeholder below.
//
// A document keeps its own layout and the meaning of its colours. Each colour
// in its style rules and inline styles is replaced by the theme colour playing
// the same part: a neutral by where it sits between the document's own
// background and text colour, a chromatic colour by its hue. The authored
// values are kept, so a theme change maps from them again without a reload.
(() => {
  const T = /*PALETTE*/ {};
  const KEY = Symbol.for('agent-interface.theme');
  const S = window[KEY] || (window[KEY] = { saved: new WeakMap(), parsed: new Map() });

  // WebKit can keep a native scrollbar if the page lays out before
  // DOMContentLoaded. Adopt a sheet so the page's first <style> remains
  // document.styleSheets[0]. Do this before wrapping replaceSync below.
  if (!S.booted && document.readyState === 'loading' && document.adoptedStyleSheets) {
    try {
      const sheet = new CSSStyleSheet();
      sheet.replaceSync(T.scrollbar);
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
      S.earlyScrollbar = sheet;
    } catch {
      // Older WebKit without constructable sheets gets the rules at apply().
    }
  }

  const KEEP = new Set([
    'transparent', 'currentcolor', 'inherit', 'initial', 'unset', 'revert',
    'revert-layer', 'none', 'auto',
  ]);
  const COLOR = /(?:^|-)color$|^background-image$/;
  // Properties that draw a line, and the kind `mapped` takes their colour as.
  const LINES = /^(?:border|outline|column-rule)/;
  const LINE = 'line';
  // Colour functions up to three parentheses deep, as with nested fallbacks.
  const TOKEN =
    /#[0-9a-f]{3,8}\b|\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color|color-mix)\((?:[^()]|\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*\))*\)|\b[a-z]+\b/gi;
  const pixel = document.createElement('canvas');
  pixel.width = pixel.height = 1;
  const context = pixel.getContext('2d', { willReadFrequently: true });

  // A CSS colour as { r, g, b, a } with channels in 0..1, or null.
  const parse = (text) => {
    const key = text.trim().toLowerCase();
    if (!key || KEEP.has(key) || !context) return null;
    // In a document without a doctype the canvas reads bare hex digits, as in
    // `--weight: 700`, as a colour; no colour value is written that way.
    if (/^[0-9a-f]+$/.test(key)) return null;
    if (S.parsed.has(key)) return S.parsed.get(key);
    const read = (first) => {
      context.fillStyle = first;
      context.fillStyle = key;
      return context.fillStyle;
    };
    const value = read('#000000');
    let color = null;
    if (value === read('#ffffff')) {
      const hex = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/.exec(value);
      const rgba = /^rgba\((\d+), (\d+), (\d+), ([\d.]+)\)$/.exec(value);
      if (hex) {
        const [r, g, b] = hex.slice(1).map((part) => parseInt(part, 16) / 255);
        color = { r, g, b, a: 1 };
      } else if (rgba) {
        color = { r: rgba[1] / 255, g: rgba[2] / 255, b: rgba[3] / 255, a: +rgba[4] };
      } else {
        // Another colour space, such as oklch() or color(): paint it and
        // read back the sRGB pixel.
        context.clearRect(0, 0, 1, 1);
        context.fillRect(0, 0, 1, 1);
        const [r, g, b, a] = context.getImageData(0, 0, 1, 1).data;
        color = { r: r / 255, g: g / 255, b: b / 255, a: a / 255 };
      }
    }
    if (S.parsed.size > 4096) S.parsed.clear();
    S.parsed.set(key, color);
    return color;
  };

  const linear = (v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
  // The contrast ratio between two colours, from 1 to 21.
  const contrast = (one, two) => {
    const luminance = ({ r, g, b }) =>
      0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    const [high, low] = [luminance(one), luminance(two)].sort((x, y) => y - x);
    return (high + 0.05) / (low + 0.05);
  };

  // Lightness, chroma and hue in OKLab, where equal steps look equal.
  const oklch = ({ r, g, b }) => {
    const [lr, lg, lb] = [linear(r), linear(g), linear(b)];
    const l = Math.cbrt(0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb);
    const m = Math.cbrt(0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb);
    const s = Math.cbrt(0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb);
    const A = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
    const B = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
    return {
      l: 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
      c: Math.hypot(A, B),
      h: Math.atan2(B, A),
    };
  };
  const mix = (from, to, amount) => ({
    r: from.r + (to.r - from.r) * amount,
    g: from.g + (to.g - from.g) * amount,
    b: from.b + (to.b - from.b) * amount,
  });
  const css = ({ r, g, b }, alpha) => {
    const part = (v) => Math.round(Math.min(1, Math.max(0, v)) * 255);
    return alpha >= 1
      ? `rgb(${part(r)}, ${part(g)}, ${part(b)})`
      : `rgba(${part(r)}, ${part(g)}, ${part(b)}, ${+alpha.toFixed(3)})`;
  };
  const BLACK = { r: 0, g: 0, b: 0 };
  const WHITE = { r: 1, g: 1, b: 1 };
  // Move `fg` towards white or black until it reads at 4.5:1 on every fill in
  // `fills`, taking the smaller move; null if already readable or neither works.
  const readableOn = (fg, fills) => {
    const byte = (v) => Math.round(Math.min(1, Math.max(0, v)) * 255) / 255;
    const reads = (cand) =>
      fills.every((bg) => contrast(fg.a < 1 ? mix(bg, cand, fg.a) : cand, bg) >= 4.5);
    if (reads(fg)) return null;
    let best = null;
    for (const pole of [WHITE, BLACK]) {
      if (!reads(pole)) continue;
      let lo = 0;
      let hi = 1;
      let hit = pole;
      for (let i = 0; i < 12; i += 1) {
        const mid = (lo + hi) / 2;
        const m = mix(fg, pole, mid);
        const cand = { r: byte(m.r), g: byte(m.g), b: byte(m.b) };
        if (reads(cand)) { hit = cand; hi = mid; } else lo = mid;
      }
      if (!best || hi < best.at) best = { at: hi, color: hit };
    }
    return best ? css(best.color, fg.a) : null;
  };

  const theme = Object.fromEntries(
    Object.entries(T.ramp || {}).map(([name, value]) => [name, parse(value)]),
  );
  // The theme colours the stylesheet gives these elements where they read.
  const own = [
    ['a', parse((T.variables || {}).accent || '')],
    ['code, kbd, samp', parse((T.variables || {}).code || '')],
    ['blockquote', parse((T.variables || {}).muted || '')],
  ];
  const OWN = own.map(([selector]) => selector).join(', ');
  // The default fills the stylesheet gives these, which the text in them
  // must read on.
  const fills = [
    ['pre', parse((T.variables || {}).block || '')],
    ['th', parse((T.variables || {})['table-head'] || '')],
    ['code, kbd, samp', parse((T.variables || {})['code-fill'] || '')],
  ];
  const FILLS = fills.map(([selector]) => selector).join(', ');
  // Each theme colour's hue, and where it sits between the theme's page (0)
  // and text (1).
  const hues = (T.hues || []).map((value) => {
    const color = parse(value);
    const { l, h } = oklch(color);
    const [page, text] = [oklch(theme.page).l, oklch(theme.text).l];
    return { color, h, at: Math.min(1, Math.max(0.05, (l - page) / (text - page))) };
  });
  // Where a neutral sits between the page (0) and its text (1), in the theme.
  const TINT = 0.07;
  const ramp = [
    [0, theme.page], [TINT, theme.tint], [0.2, theme.lineStrong], [0.4, theme.faint],
    [0.6, theme.muted], [0.9, theme.text2], [1, theme.text],
  ];
  // Page lightness and distance to text, measured before mapping, and where a
  // sheet over the page that holds the text sits; 0 without one.
  let page = { from: 1, span: -1, sheet: 0 };

  // `color` in the theme. `fill` says whether it is a background (true), a line
  // such as a border (LINE), another foreground such as text (false), or unknown
  // (null), as in a custom property, where a colour close to the page is taken as
  // a fill.
  const mapped = (color, fill) => {
    const { l, c, h } = oklch(color);
    // Map the colour only. The browser composites it over the actual backdrop.
    let at = Math.min(1, (l - page.from) / page.span);
    if (c >= 0.045 && hues.length) {
      const turn = (d) => Math.abs(Math.atan2(Math.sin(d), Math.cos(d)));
      const hue = hues.reduce((best, next) => (turn(next.h - h) < turn(best.h - h) ? next : best));
      // The theme's colour for that hue, as far from the page as the authored
      // colour was, so a deep badge under light text stays deep and dark text
      // on a pale badge stays dark. A foreground reaches the full colour by
      // halfway to the text colour, where most text colours sit.
      const asFill = fill === null ? at < 0.35 : fill === true;
      const reach = asFill ? hue.at : Math.min(hue.at, 0.55);
      const amount = Math.min(1, Math.max(0.16, at / reach));
      return css(mix(theme.page, hue.color, amount), color.a);
    }
    // A sheet that holds the text takes the theme's page. The fills from there to
    // the first fifth of the way to the text move up in step, the body at most to
    // the tint, and so do lines, which would vanish in them; no text does.
    if (page.sheet < -0.005 && fill !== false && at < 0.2) {
      const body = Math.min(TINT, (0.2 * page.sheet) / (page.sheet - 0.2));
      at = at < 0 ? Math.max(0, body * (1 - at / page.sheet)) : body + at * (1 - body / 0.2);
    }
    // Lighter than a light page, or darker than a dark one: a raised card.
    if (at < -0.005) return css(theme.raised, color.a);
    let below = ramp[0];
    for (const stop of ramp) {
      if (at <= stop[0]) {
        const span = stop[0] - below[0];
        return css(span ? mix(below[1], stop[1], (at - below[0]) / span) : stop[1], color.a);
      }
      below = stop;
    }
    return css(theme.text, color.a);
  };

  // Custom properties used as the channels of a colour, as in
  // `rgb(var(--bg))` or `hsl(var(--background))`, with that function. CSS
  // resolves them on each element, so they are mapped where they are defined.
  let channels = new Map();
  // Properties defined as another one, as in `--panel: var(--base)`: a
  // channel property's alias makes the property it names one too.
  let aliases = new Map();
  // The channel argument may hold fallbacks, as in
  // `rgb(var(--theme-bg, var(--background)))`; every property it names counts.
  const CHANNELS =
    /\b(rgba?|hsla?)\(\s*(var\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*\))/gi;
  const ALIASES = /(--[\w-]+)\s*:\s*(var\([^;}]*)/g;
  const REFERENCES = /var\(\s*(--[\w-]+)/g;
  // Colours built from one property per component, as in
  // `rgb(var(--r) var(--g) var(--b))`: mapped together where one block
  // defines all three.
  let triples = new Map();
  const TRIPLES =
    /\b(rgba?|hsla?)\(\s*var\(\s*(--[\w-]+)\s*\)\s*,?\s*var\(\s*(--[\w-]+)\s*\)\s*,?\s*var\(\s*(--[\w-]+)\s*\)/gi;
  // Note the channel properties, aliases and component triples `text` uses;
  // whether any of the properties or triples was new.
  const learn = (text) => {
    let fresh = false;
    const add = (name, fn) => {
      if (channels.has(name)) return;
      channels.set(name, fn);
      fresh = true;
      for (const target of aliases.get(name) || []) add(target, fn);
    };
    // Every property an alias names, its fallbacks' included, as in
    // `--surface: var(--missing, var(--base))`.
    for (const [, name, value] of text.matchAll(ALIASES)) {
      if (!aliases.has(name)) aliases.set(name, new Set());
      for (const [, target] of value.matchAll(REFERENCES)) {
        aliases.get(name).add(target);
        if (channels.has(name)) add(target, channels.get(name));
      }
    }
    for (const [, fn, ...names] of text.matchAll(TRIPLES)) {
      const key = names.join();
      if (!triples.has(key)) fresh = true;
      triples.set(key, [fn.toLowerCase().startsWith('hsl') ? 'hsl' : 'rgb', names]);
    }
    for (const [, fn, argument] of text.matchAll(CHANNELS)) {
      for (const [, name] of argument.matchAll(REFERENCES)) {
        add(name, fn.toLowerCase().startsWith('hsl') ? 'hsl' : 'rgb');
      }
    }
    return fresh;
  };

  // Channels in the theme, written as they were: `0 0 0`, `0, 0, 0`, or for
  // hsl `0 0% 0%`, with any alpha they carry. An alias keeps its reference
  // and has its fallback mapped.
  const rechannel = (value, fn) => {
    const alias = /^\s*var\(\s*(--[\w-]+)\s*,\s*([^]+)\)\s*$/.exec(value);
    if (alias) {
      const fallback = rechannel(alias[2], fn);
      return fallback ? `var(${alias[1]}, ${fallback})` : null;
    }
    let tail = '';
    const slash = value.indexOf('/');
    const commas = value.split(',');
    if (slash >= 0) {
      tail = ` / ${value.slice(slash + 1).trim()}`;
      value = value.slice(0, slash);
    } else if (commas.length === 4) {
      tail = `, ${commas[3].trim()}`;
      value = commas.slice(0, 3).join(',');
    }
    const color = parse(`${fn}(${value})`);
    if (!color || color.a <= 0) return null;
    const { r, g, b } = parse(mapped({ ...color, a: 1 }, null));
    return components({ r, g, b }, fn).join(value.includes(',') ? ', ' : ' ') + tail;
  };

  // A colour's three components as written for `fn`: rgb 0 to 255, or hsl
  // degrees and percentages.
  const components = ({ r, g, b }, fn) => {
    if (fn !== 'hsl') return [r, g, b].map((v) => String(Math.round(v * 255)));
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    const l = (max + min) / 2;
    const d = max - min;
    const s = d ? d / (1 - Math.abs(2 * l - 1)) : 0;
    let h = 0;
    if (d) h = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
    return [`${+((h * 60 + 360) % 360).toFixed(1)}`, `${+(s * 100).toFixed(1)}%`, `${+(l * 100).toFixed(1)}%`];
  };

  // A colour function whose alpha is a var(), as in `rgb(1 2 3 / var(--a))`:
  // its colour is mapped and its alpha kept. A var() elsewhere in it is a
  // channel or colour property, mapped where it is defined.
  const ALPHA = /^([a-z]+)\((.*?)(?:\s*\/\s*|\s*,\s*)(var\(.*\))\)$/is;
  const alpha = (token, fill) => {
    const match = ALPHA.exec(token);
    if (!match || match[2].includes('var(')) return token;
    const color = parse(`${match[1]}(${match[2]})`);
    if (!color) return token;
    const { r, g, b } = parse(mapped({ ...color, a: 1 }, fill));
    const part = (v) => Math.round(v * 255);
    return `rgb(${part(r)} ${part(g)} ${part(b)} / ${match[3]})`;
  };

  // A colour function with a var() in it: an alpha var() keeps its alpha; a
  // channel var()'s fallback channels are mapped, as in
  // `rgb(var(--bg, 255 255 255))`; otherwise the literal colours among its
  // arguments are, as in `color-mix(in srgb, var(--accent) 10%, white)`.
  const within = (token, fill) => {
    const kept = alpha(token, fill);
    if (kept !== token) return kept;
    const call = /^([a-z-]+)\(([^]*)\)$/i.exec(token);
    if (!call) return token;
    // The var() may hold nested fallbacks and be followed by an alpha, as in
    // `rgb(var(--a, var(--b, 255 255 255)) / 0.9)`; the alpha is kept.
    const argument = call[2].trimStart();
    if (/^(rgba?|hsla?)$/i.test(call[1]) && argument.startsWith('var(')) {
      let depth = 0;
      let end = 0;
      for (; end < argument.length; end += 1) {
        if (argument[end] === '(') depth += 1;
        else if (argument[end] === ')' && (depth -= 1) === 0) break;
      }
      const fn = call[1].toLowerCase().startsWith('hsl') ? 'hsl' : 'rgb';
      const mapped = rechannel(argument.slice(0, end + 1), fn);
      return mapped ? `${call[1]}(${mapped}${argument.slice(end + 1)})` : token;
    }
    return `${call[1]}(${recolor(call[2], fill)})`;
  };

  // `value` with each colour in it mapped, as a fill or a foreground.
  const recolor = (value, fill) => {
    if (value.includes('url(')) return value;
    return value.replace(TOKEN, (token, at) => {
      const before = value[at - 1] || '';
      const after = value[at + token.length] || '';
      const word = /^[a-z]+$/i.test(token);
      if (word && (/[-\w]/.test(before) || /[-\w(]/.test(after))) return token;
      if (token.includes('var(')) return within(token, fill);
      const color = parse(token);
      return color && color.a > 0 ? mapped(color, fill) : token;
    });
  };

  // Shorthands that carry a colour. Written with var(), their longhands read
  // as empty until the page is drawn, so the shorthand itself is mapped.
  const SHORTHAND =
    /^(?:background|border(?:-(?:top|right|bottom|left|block|inline)(?:-(?:start|end))?)?|outline|text-decoration|column-rule|text-emphasis)$/;

  const names = (style) => {
    const found = new Set(Array.from(style));
    for (const [, name] of style.cssText.matchAll(/(?:^|[;{\s])(--[\w-]+|[a-z-]+)\s*:/g)) {
      if (name.startsWith('--') || SHORTHAND.test(name)) found.add(name);
    }
    return found;
  };

  // Put back what the document wrote, unless it has since written anew.
  const restore = (style) => {
    for (const [name, value, priority, applied] of S.saved.get(style) || []) {
      if (style.getPropertyValue(name) === applied) style.setProperty(name, value, priority);
    }
    S.saved.delete(style);
  };

  // A rule that reaches only SVG content, which keeps its own colours like
  // the graphic's inline styles; a rule matching nothing yet is mapped.
  // State pseudo-classes are set aside, so `svg:hover` counts before a hover.
  const STATE =
    /:(?:hover|focus-within|focus-visible|focus|active|visited|checked|target)(?![\w-])/g;
  // A negation or list that holds only states goes with them, so
  // `svg:not(:hover)` reads as `svg`, not the invalid `svg:not()`.
  const ONLY = new RegExp(`:(?:not|is|where)\\((?:\\s*,?\\s*${STATE.source})+\\s*\\)`, 'g');
  const graphic = (rule) => {
    try {
      const found = document.querySelectorAll(
        rule.selectorText.replace(ONLY, '').replace(STATE, ''),
      );
      return found.length > 0 && Array.from(found).every((element) => element.closest('svg'));
    } catch {
      return false;
    }
  };

  const remap = (style, rule) => {
    const changes = [];
    for (const name of names(style)) {
      const value = style.getPropertyValue(name);
      if (!value) continue;
      let next = null;
      if (name.startsWith('--') && !name.startsWith('--ai-')) {
        // A property that holds one colour, a gradient, or another property
        // with a fallback; a shadow or a list keeps its own colours.
        const color = parse(value);
        if (color) {
          if (color.a > 0) next = mapped(color, null);
        } else if (channels.has(name)) {
          next = rechannel(value, channels.get(name));
        } else if (/gradient\(|^\s*var\(|^\s*[a-z-]+\([^]*\)\s*$/i.test(value)) {
          next = recolor(value, null);
        }
      } else if (COLOR.test(name) || (SHORTHAND.test(name) && value.includes('var('))) {
        next = recolor(value, name.startsWith('background') || (LINES.test(name) && LINE));
      }
      if (next && next !== value) changes.push([name, value, style.getPropertyPriority(name), next]);
    }
    for (const [fn, parts] of triples.values()) {
      const values = parts.map((name) => style.getPropertyValue(name).trim());
      if (values.some((value) => !value || value.includes('var('))) continue;
      const color = parse(`${fn}(${values.join(' ')})`);
      if (!color || color.a <= 0) continue;
      const next = components(parse(mapped({ ...color, a: 1 }, null)), fn);
      parts.forEach((name, at) => {
        if (next[at] !== values[at]) {
          changes.push([name, style.getPropertyValue(name), style.getPropertyPriority(name), next[at]]);
        }
      });
    }
    if (!changes.length) return;
    if (rule && graphic(rule)) {
      S.kept.push(rule);
      return;
    }
    for (const change of changes) {
      style.setProperty(change[0], change[3], change[2]);
      change[3] = style.getPropertyValue(change[0]);
    }
    S.saved.set(style, changes);
  };

  // Whether any rule depends on hover, focus or press, which change fills
  // without changing the document.
  const STATES =
    /:(?:hover|focus-within|focus-visible|focus|active|checked|indeterminate)(?![\w-])/;
  let interactive = false;
  // Whether the document styles its own selection.
  let selecting = false;
  // Whether any rule or sheet depends on viewport or container size.
  let responsive = false;
  // Whether any rule or inline style may animate a late colour write, or an
  // unreadable sheet could hold one.
  let fades = false;
  // Whether the document declares or uses any CSS cascade layer.
  let layered = false;
  // Walked style sheets with their active and media state for skip checks.
  let sheets = [];
  const ownStyle = (node) => Boolean(node && (node === S.style || node === S.layer));

  // Every style declaration the document wrote: rules, nested rules, inline.
  const declarations = () => {
    const out = [];
    interactive = false;
    selecting = false;
    responsive = false;
    fades = false;
    layered = false;
    sheets = [];
    const walk = (rules) => {
      for (const rule of rules) {
        if (rule.type === CSSRule.KEYFRAMES_RULE || rule.type === CSSRule.FONT_FACE_RULE) continue;
        if ('containerQuery' in rule || rule.media?.length > 0) responsive = true;
        if (
          (typeof CSSLayerBlockRule === 'function' && rule instanceof CSSLayerBlockRule) ||
          (typeof CSSLayerStatementRule === 'function' && rule instanceof CSSLayerStatementRule) ||
          rule.layerName != null
        ) {
          layered = true;
        }
        if (rule.style) {
          if (rule.style.cssText.includes('transition')) fades = true;
          out.push([rule.style, rule.selectorText ? rule : null]);
        }
        if (STATES.test(rule.selectorText || '')) interactive = true;
        if ((rule.selectorText || '').includes('::selection')) selecting = true;
        if (rule.cssRules) walk(rule.cssRules);
        // An imported sheet the document may read, such as a data: URL.
        if (rule.styleSheet) {
          if (rule.styleSheet.media?.length > 0) responsive = true;
          sheets.push([
            rule.styleSheet,
            rule.styleSheet.disabled,
            rule.styleSheet.media?.mediaText || '',
          ]);
          try {
            walk(rule.styleSheet.cssRules);
          } catch {
            // One it may not read keeps its colours, and may hold size or transition rules.
            responsive = true;
            fades = true;
          }
        }
      }
    };
    for (const sheet of [...document.styleSheets, ...(document.adoptedStyleSheets || [])]) {
      if (sheet === S.earlyScrollbar || ownStyle(sheet.ownerNode)) continue;
      if (sheet.media?.length > 0) responsive = true;
      sheets.push([sheet, sheet.disabled, sheet.media?.mediaText || '']);
      try {
        walk(sheet.cssRules);
      } catch {
        // A sheet the document may not read keeps its colours, and may hold size or transition rules.
        responsive = true;
        fades = true;
      }
    }
    for (const element of document.querySelectorAll('[style]')) {
      if (element.style.cssText.includes('transition')) fades = true;
      if (!element.closest('svg')) out.push([element.style, null, element]);
    }
    return out;
  };

  // The elements that have words of their own.
  const texts = () => {
    const says = (node) => node.nodeType === Node.TEXT_NODE && node.data.trim();
    const parts = document.body?.querySelectorAll(':not(script, style, noscript, svg, svg *)') ?? [];
    return [...parts].filter((part) => [...part.childNodes].some(says));
  };

  // The elements that each hold the middle half of the document's text, the
  // innermost first. A sheet laid over the page, as `main { background: #fff }` on
  // a grey body, is one of them; a card among others is not.
  const holders = () => {
    const parts = texts();
    const first = Math.floor(parts.length / 4);
    const last = parts[parts.length - 1 - first];
    const found = [];
    for (let at = parts[first]; at && at !== document.body; at = at.parentElement) {
      if (at.contains(last)) found.push(at);
    }
    return found;
  };

  const measure = () => {
    const solid = (element, property) => {
      const color = element && parse(getComputedStyle(element)[property]);
      return color && color.a > 0.5 ? color : null;
    };
    const white = { r: 1, g: 1, b: 1 };
    const black = { r: 0, g: 0, b: 0 };
    const ink = solid(document.body || document.documentElement, 'color');
    const text = ink ? oklch(ink).l : 0;
    const body = solid(document.body, 'backgroundColor');
    const fill = body ?? solid(document.documentElement, 'backgroundColor') ?? (text > 0.6 ? black : white);
    const from = oklch(fill).l;
    // Text too close to its page says nothing about which end is which, nor does
    // text darker than a dark page: the black of a body that names no text colour.
    const unread = text < from && from < 0.5 && contrast(fill, ink ?? black) < 3;
    page = unread || Math.abs(text - from) < 0.2
      ? text > 0.5
        ? { from: 0, span: 1 }
        : { from: 1, span: -1 }
      : { from, span: text - from };
    // On the light fallback, ink just lighter than a dark body can also be
    // intended for the paper. Only the backdrop changes in either case.
    const darkBody = body && page.from === 1 && from < 0.5 && contrast(fill, ink ?? black) < 3;
    // The sheet lies beyond the page, seen from the text.
    const at = holders().map((element) => {
      const own = solid(element, 'backgroundColor');
      if (!own) return 0;
      const { l, c } = oklch(own);
      const position = (l - page.from) / page.span;
      if (darkBody && own.a === 1 && c < 0.045 && position <= TINT) page.backdrop = true;
      return position;
    });
    page.sheet = Math.min(0, ...at);
    // On the fallback scale pale paper is already near the page. Tint only the
    // body behind it, leaving the same colour elsewhere on its usual scale.
    return page.backdrop ? `body{background-color:${css(theme.tint, body.a)}!important}` : '';
  };

  const host = () => {
    const style = S.style || (S.style = document.createElement('style'));
    const parent = document.head || document.documentElement;
    if (layered) {
      const layer = S.layer || (S.layer = document.createElement('style'));
      if (!layer.textContent) layer.textContent = '@layer ai-defaults;';
      if (parent.firstElementChild !== layer) parent.prepend(layer);
    }
    if (parent.lastElementChild !== style) parent.append(style);
    return style;
  };

  // The fill an element is read against: its own, else the nearest behind
  // it; null when that is an image or gradient.
  // Translucent fills are laid over what is behind them.
  const behind = (element, cache) => {
    const chain = [];
    let base = theme.page;
    for (let at = element; at; at = at.parentElement) {
      if (cache?.has(at)) {
        base = cache.get(at);
        break;
      }
      const style = getComputedStyle(at);
      if (style.backgroundImage !== 'none') {
        base = null;
        cache?.set(at, null);
        break;
      }
      const fill = parse(style.backgroundColor);
      if (fill && fill.a >= 0.999) {
        // Mark the backdrop, never the parsed colour shared by other fills.
        base = page.backdrop && at === document.body ? { ...fill, onBody: true } : fill;
        cache?.set(at, base);
        break;
      }
      chain.push([at, fill && fill.a > 0 ? fill : null]);
    }
    let result = base;
    for (let i = chain.length - 1; i >= 0; i -= 1) {
      const [at, fill] = chain[i];
      if (result && fill) {
        const over = mix(result, fill, fill.a);
        if (result.onBody || (page.backdrop && at === document.body)) over.onBody = true;
        result = over;
      }
      cache?.set(at, result);
    }
    return result;
  };

  // The `data-ai-own` value for `element`, or null when the theme's `color`
  // reads against what is behind it. The mark says which of the theme's text
  // and page colours reads better there, for an element the document gives no
  // colour.
  const ownMark = (element, color, cache) => {
    const fill = behind(element, cache);
    if (fill && color && contrast(fill, color) >= 3) return null;
    const ink = fill && contrast(fill, theme.text) >= contrast(fill, theme.page);
    return fill ? (ink ? 'ink' : 'page') : '';
  };

  // Whether every piece of text in `element` reads on `fill`, apart from
  // parts that have a fill of their own.
  const fits = (element, fill) => {
    const seen = new Set();
    const check = (part) => {
      let text = false;
      for (let node = part.firstChild; node; node = node.nextSibling) {
        if (node.nodeType === Node.TEXT_NODE && node.data.trim()) {
          text = true;
          break;
        }
      }
      if (!text) return true;
      const style = getComputedStyle(part);
      if (part !== element && (parse(style.backgroundColor)?.a || 0) > 0.5) return true;
      if (seen.has(style.color)) return true;
      seen.add(style.color);
      const ink = parse(style.color);
      return Boolean(ink && contrast(ink, fill) >= 3);
    };
    if (!check(element)) return false;
    if (element.firstElementChild) {
      for (const part of element.querySelectorAll('*')) {
        if (!check(part)) return false;
      }
    }
    return true;
  };

  // The stylesheet gives links, inline code and quotes the theme's link, code
  // and muted colours, except where that would be hard to read against what
  // is behind them; those keep the text colour mapped for their fill.
  // Reads run before writes in each phase: fill checks then fill marks, then
  // link/code/quote checks (which depend on those fill marks) then their marks.
  const readable = (root) => {
    if (!root) return;
    // A code block or header takes the default fill only where all its text
    // reads on it; otherwise it keeps the fill behind it, such as its row's.
    // Removing a nested element's fill exposes its text to its nearest FILLS
    // ancestor, so re-check changed elements' nearest FILLS ancestors upwards.
    const checkFill = (element) => {
      if (!element.matches('pre, th') && element.closest('pre')) return null;
      const fill = fills.find(([selector]) => element.matches(selector))[1];
      const ownFill = !fill || !fits(element, fill);
      return element.hasAttribute('data-ai-own-fill') !== ownFill ? ownFill : null;
    };
    const blocks = root.matches?.(FILLS) ? [root] : [];
    let pending = [...blocks, ...root.querySelectorAll(FILLS)];
    while (pending.length) {
      const fillWrites = [];
      for (const element of pending) {
        const ownFill = checkFill(element);
        if (ownFill !== null) fillWrites.push([element, ownFill]);
      }
      if (!fillWrites.length) break;
      for (const [element, ownFill] of fillWrites) {
        element.toggleAttribute('data-ai-own-fill', ownFill);
      }
      const parents = new Set();
      for (const [element] of fillWrites) {
        const ancestor = element.parentElement?.closest(FILLS);
        if (ancestor && (root === document || root.contains(ancestor))) parents.add(ancestor);
      }
      pending = [...parents];
    }
    const found = root.matches?.(OWN) ? [root] : [];
    const fillsCache = new Map();
    const ownWrites = new Map();
    for (const element of [...found, ...root.querySelectorAll(OWN)]) {
      // Code in a code block takes the block's colour; a link there is still
      // given the link colour, so it is checked.
      if (element.closest('svg') || (!element.matches('a') && element.closest('pre'))) continue;
      // Inside a link the link colour wins, so that is the colour to check.
      const link = element.parentElement?.closest('a');
      const color = (link ? own[0] : own.find(([selector]) => element.matches(selector)))[1];
      ownWrites.set(element, ownMark(element, color, fillsCache));
      // The link colour reaches inside a link too: a part with its own fill
      // keeps its own colour where the link colour would not read on it.
      if (!element.matches('a') || !element.firstElementChild) continue;
      for (const part of element.querySelectorAll('*')) {
        const style = getComputedStyle(part);
        const filled = style.backgroundImage !== 'none' || (parse(style.backgroundColor)?.a || 0) > 0;
        ownWrites.set(part, filled ? ownMark(part, color, fillsCache) : null);
      }
    }
    for (const [element, value] of ownWrites) {
      if (value === null) {
        if (element.hasAttribute('data-ai-own')) element.removeAttribute('data-ai-own');
      } else if (element.getAttribute('data-ai-own') !== value) {
        element.setAttribute('data-ai-own', value);
      }
    }
  };

  // Held while colours are restored, measured and mapped, so the document's
  // own transitions neither show the old colours nor are read mid-way.
  const HOLD = '*,*::before,*::after{transition:none!important;}';
  // Measuring colours forces layout. Keep the scrollbar in place throughout.
  const MEASURE = HOLD + T.scrollbar;
  // A document using light-dark() is measured in the scheme it will be drawn
  // in. Any other keeps its own, since the scheme also sets the browser's
  // default text colour, which the measurement reads.
  const SCHEME = `:root{color-scheme:${T.scheme}!important}`;
  // Selected text keeps its own colour over a translucent accent, as in
  // native readers; a document that styles its selection keeps that, mapped.
  const SELECTION = '::selection{background:var(--ai-selection)!important;}';

  // SVG keeps its authored colours, including those it takes from custom
  // properties set outside it: each outermost graphic whose values the
  // mapping changed holds the authored ones through a host rule with no
  // specificity, so the document's own rules for the graphic, such as
  // svg:hover, and its inline style still win.
  const pin = (all) => {
    for (const svg of document.querySelectorAll('[data-ai-pin]')) svg.removeAttribute('data-ai-pin');
    S.pins = 0;
    const props = new Set();
    for (const [style] of all) {
      for (const name of names(style)) {
        if (name.startsWith('--') && !name.startsWith('--ai-')) props.add(name);
      }
    }
    if (!props.size) return () => '';
    const graphics = Array.from(document.querySelectorAll('svg')).filter(
      (svg) => !svg.parentElement?.closest('svg'),
    );
    const authored = graphics.map((svg) => {
      const style = getComputedStyle(svg);
      return [svg, [...props].map((name) => [name, style.getPropertyValue(name)])];
    });
    return () => {
      let css = '';
      authored.forEach(([svg, values], index) => {
        // Only the properties whose value here the mapping changed, aliases
        // of mapped properties included: a layout value such as a width keeps
        // following its media queries.
        const now = getComputedStyle(svg);
        const held = values
          .filter(([name, value]) => value && now.getPropertyValue(name) !== value)
          .map(([name, value]) => `${name}:${value.trim()};`)
          .join('');
        if (!held) return;
        svg.setAttribute('data-ai-pin', index);
        css += `:where(svg[data-ai-pin="${index}"]){${held}}`;
        S.pins += 1;
      });
      return css;
    };
  };

  // Keep chromatic text and captions over a tinted body readable. Read all
  // declarations and backdrops before correcting the colours.
  const recontrast = (all, scoped) => {
    const kept = new Set(S.kept || []);
    const cache = new Map();
    const results = new Map();
    const writes = [];
    let top = false;
    const rootStyle = getComputedStyle(document.body || document.documentElement);
    const strip = (selector) => selector.replace(ONLY, '').replace(STATE, '');
    const match = (rule, element) => {
      if (element) return [element];
      if (!rule?.selectorText) return [];
      try { return document.querySelectorAll(strip(rule.selectorText)); }
      catch { return []; }
    };
    const topOnly = (rule, element) =>
      element
        ? element === document.documentElement || element === document.body
        : Array.from(match(rule, null)).every(
            (el) => el === document.documentElement || el === document.body,
          );
    const nonTop = new Set(scoped || []);
    for (const [style, rule, element] of all) {
      const defined = [...names(style)].filter((n) => n.startsWith('--') && !n.startsWith('--ai-'));
      if (defined.length && !topOnly(rule, element)) {
        for (const n of defined) nonTop.add(n);
      }
    }
    if (!scoped) S.scoped = nonTop;
    for (const [style, rule, element] of all) {
      if ((rule && kept.has(rule)) || element?.closest('svg, .ai-git, .ai-json, .ai-video')) continue;
      const raw = style.getPropertyValue('color');
      if (!raw || KEEP.has(raw.trim().toLowerCase())) continue;
      let fg = parse(raw);
      if (!fg) {
        const ref = /^\s*var\(\s*(--[\w-]+)\s*(?:,\s*(?:[^()]|\([^()]*\))*)?\)\s*$/.exec(raw);
        if (!ref || ref[1].startsWith('--ai-') || nonTop.has(ref[1])) continue;
        fg = parse(rootStyle.getPropertyValue(ref[1]));
      }
      if (!fg || fg.a <= 0) continue;
      const neutral = oklch(fg).c < 0.045;
      if (neutral && !page.backdrop) continue;
      const matched = match(rule, element);
      if (rule && matched.length && Array.from(matched).every((el) => el.closest('svg'))) continue;
      const bgImg = style.getPropertyValue('background-image');
      const ownBg = !bgImg || bgImg === 'none' ? parse(style.getPropertyValue('background-color')) : null;
      const solidOwn = ownBg && ownBg.a >= 0.999 ? ownBg : null;
      const stateful = Boolean(rule?.selectorText && strip(rule.selectorText) !== rule.selectorText);
      const fills = new Map();
      const captions = [];
      let elsewhere = false;
      const fgCss = css(fg, fg.a);
      if (stateful && solidOwn) {
        if (Array.from(matched).some((el) => el.parentElement?.closest('svg'))) continue;
        fills.set(css(solidOwn, 1), solidOwn);
      } else {
        let image = false;
        for (const el of matched) {
          if (el.closest('.ai-git, .ai-json, .ai-video')) continue;
          const computed = parse(getComputedStyle(el).color);
          if (!computed || css(computed, computed.a) !== fgCss) continue;
          const bg = el.parentElement?.closest('svg') ? null : behind(el, cache);
          if (!bg) { image = true; break; }
          if (neutral) {
            if (!bg.onBody) { elsewhere = true; continue; }
            captions.push(el);
          }
          fills.set(css(bg, 1), bg);
        }
        if (image) continue;
        if (!fills.size) {
          if (solidOwn) fills.set(css(solidOwn, 1), solidOwn);
          else continue;
        }
      }
      // A pale caption that read on the dark body may disappear on its tint.
      if (neutral && !captions.length) continue;
      const key = `${fgCss}|${[...fills.keys()].sort().join(';')}`;
      if (!results.has(key)) results.set(key, readableOn(fg, [...fills.values()]));
      const next = results.get(key);
      if (next) {
        const priority = style.getPropertyPriority('color');
        // A rule shared with a chip must keep its ink there. Correct just
        // the captions over the tint, saving their own inline declarations.
        if (elsewhere) {
          for (const el of captions) writes.push([el.style, next, priority]);
        } else {
          writes.push([style, next, priority]);
        }
        if (
          Array.from(matched).some(
            (el) => el === document.documentElement || el === document.body,
          )
        ) {
          top = true;
        }
      }
    }
    for (const [style, next, priority] of writes) {
      const before = style.getPropertyValue('color');
      const originalPriority = style.getPropertyPriority('color');
      style.setProperty('color', next, priority || originalPriority);
      const applied = style.getPropertyValue('color');
      const saved = S.saved.get(style) || [];
      const entry = saved.find(([name]) => name === 'color');
      if (entry) entry[3] = applied;
      else { saved.push(['color', before, originalPriority, applied]); S.saved.set(style, saved); }
    }
    return top;
  };

  // Mark the wrappers near the top that hold the document's text and limit
  // its width, as `main { max-width: 60rem; margin: 0 auto }` does, so the
  // reader's column replaces them. An element set to one side is left alone.
  const column = () => {
    if (!document.body) return;
    const near = [...document.body.children].flatMap((child) => [child, ...child.children]);
    for (const element of near) {
      if (element.hasAttribute('data-ai-column') || element.closest('svg')) continue;
      const style = getComputedStyle(element);
      if (style.maxWidth === 'none') continue;
      if (Math.abs(parseFloat(style.marginLeft) - parseFloat(style.marginRight)) > 0.5) continue;
      if (!element.querySelector('h1, h2, h3, p')) continue;
      const paints =
        !/^(?:transparent|rgba\(0, 0, 0, 0\))$/.test(style.backgroundColor) ||
        style.backgroundImage !== 'none' ||
        ['Top', 'Right', 'Bottom', 'Left'].some((side) => parseFloat(style[`border${side}Width`]) > 0);
      element.setAttribute('data-ai-column', paints ? 'card' : 'bare');
    }
  };

  // Computed page colours; catches selectors such as :has() or a changed selectorText,
  // and a sheet that a script has laid over the page since.
  const surface = () => [
    ...[document.documentElement, document.body].map((element) => {
      if (!element) return '';
      const style = getComputedStyle(element);
      return `${style.color}|${style.backgroundColor}|${style.backgroundImage}`;
    }),
    ...holders().map((element) => getComputedStyle(element).backgroundColor),
  ];

  // Whether a skippable pass ('load' or 'resize') sees the same rules, sheets
  // and effective page colours as at the end of the last pass.
  const same = (all, mode) => {
    if ((mode !== 'load' && mode !== 'resize') || !S.last) return false;
    if (mode === 'resize' && responsive) return false;
    const { rules, sheets: prevSheets, colors } = S.last;
    if (all.length !== rules.length || sheets.length !== prevSheets.length) return false;
    if (!all.every(([style], i) => rules[i][0] === style && rules[i][1] === style.cssText)) {
      return false;
    }
    if (
      !sheets.every(
        ([sheet, disabled, media], i) =>
          prevSheets[i][0] === sheet &&
          prevSheets[i][1] === disabled &&
          prevSheets[i][2] === media,
      )
    ) {
      return false;
    }
    const now = surface();
    return now.length === colors.length && now.every((value, i) => colors[i] === value);
  };

  const apply = (mode) => {
    if (!document.documentElement) return;
    const all = declarations();
    // Text or margins can qualify a column wrapper later with no rule changed.
    if (same(all, mode)) {
      column();
      return;
    }
    S.observer?.disconnect();
    S.busy = true;
    try {
      const style = host();
      style.textContent = MEASURE;
      // The host now carries the rules. Keep any sheets the page adopted.
      if (S.earlyScrollbar) {
        document.adoptedStyleSheets = document.adoptedStyleSheets.filter(
          (sheet) => sheet !== S.earlyScrollbar,
        );
        S.earlyScrollbar = null;
      }
      if (all.some(([declared]) => declared.cssText.includes('light-dark('))) {
        style.textContent = SCHEME + MEASURE;
      }
      all.forEach(([style]) => restore(style));
      const pinned = pin(all);
      S.kept = [];
      channels = new Map();
      aliases = new Map();
      triples = new Map();
      for (const [style] of all) learn(style.cssText);
      const backdrop = measure();
      all.forEach(([style, rule]) => remap(style, rule));
      const held = pinned();
      const variables = Object.entries(T.variables || {})
        .map(([name, value]) => `--ai-${name}:${value}!important;`)
        .join('');
      // Inline Git and JSON views and videos' cards follow the reader's colour scheme.
      const view = `.ai-git.ai-git,.ai-json.ai-json,.ai-video.ai-video{color-scheme:${T.scheme}!important}`;
      const css = `:root{color-scheme:${T.scheme}!important;${variables}}${T.css}${T.scrollbar}${view}${
        selecting ? '' : SELECTION
      }${held}${backdrop}`;
      style.textContent = HOLD + css;
      readable(document);
      column();
      let colors = surface();
      const top = recontrast(all);
      // Late writes share the restyle that releases the hold; flush under it
      // only when a rule can animate the change or body/html colours changed.
      if (top || fades) colors = surface();
      style.textContent = css;
      S.last = {
        rules: all.map(([style]) => [style, style.cssText]),
        sheets: sheets.map((entry) => entry),
        colors,
      };
      S.interactive = interactive;
    } finally {
      S.busy = false;
    }
    S.observer?.takeRecords();
    watch();
  };

  // One element's inline style, after the document changed it.
  const touch = (element) => {
    if (!(element instanceof Element) || element.closest('svg')) return;
    const style = element.style;
    // A new channel property may be defined in rules mapped without it.
    if (learn(style.cssText)) S.schedule();
    // An inline pass cannot recover a caption's colour from its shared rule.
    // Keep our correction across other edits unless the page replaced it.
    const caption = page.backdrop && S.saved.get(style)?.find(
      ([name, before, , applied]) => name === 'color' && !before && style.color === applied,
    );
    const priority = caption && style.getPropertyPriority('color');
    restore(style);
    remap(style);
    if (caption) {
      style.setProperty('color', caption[3], priority);
      const saved = S.saved.get(style) || [];
      saved.push(caption);
      S.saved.set(style, saved);
    }
  };

  // Map the whole document again, once, shortly after a change to its rules.
  S.schedule = (mode) => {
    if (mode !== 'load') S.force = true;
    if (S.queued) return;
    S.queued = true;
    // A timer, not a frame: a hidden page gets no frames.
    setTimeout(() => {
      const force = S.force;
      S.queued = false;
      S.force = false;
      window[KEY].apply(force ? undefined : 'load');
    }, 16);
  };

  // Check every link and code element again, once, shortly after: a change
  // can reach elements outside its own subtree through selectors such as
  // `.selected + a` or `:has()`.
  S.readable = readable;
  S.recheck = () => {
    const state = window[KEY];
    if (state.rechecking) return;
    state.rechecking = true;
    setTimeout(() => {
      state.rechecking = false;
      state.readable(document);
    }, 30);
  };

  // Hover, focus and press change fills without a DOM record: check again
  // when the document has rules for those states, and whenever a transition
  // or animation ends.
  if (!S.listening) {
    S.listening = true;
    const recheck = (always) => () => {
      const state = window[KEY];
      if (!always && !state.interactive) return;
      // A state rule around a graphic can change the values it holds.
      if (!always && state.pins) state.schedule();
      else state.recheck();
    };
    for (const name of [
      'pointerover', 'pointerout', 'pointerdown', 'pointerup', 'focusin', 'focusout',
      'change', 'input',
    ]) {
      document.addEventListener(name, recheck(false), true);
    }
    // A fill that moves to its new colour is read again where it settles.
    for (const name of ['transitionend', 'animationend']) {
      document.addEventListener(name, recheck(true), true);
    }
    // A style sheet that finishes loading later, such as a replaced href,
    // brings rules that were not there to map.
    document.addEventListener(
      'load',
      (event) => {
        const node = event.target;
        if (
          document.readyState !== 'loading' &&
          node &&
          !ownStyle(node) &&
          (node.nodeName === 'LINK' || node.nodeName === 'STYLE')
        ) {
          window[KEY].schedule('load');
        }
      },
      true,
    );
    // The document's own light or dark rules take over when the system
    // appearance changes, so its page and text are measured again.
    window.matchMedia?.('(prefers-color-scheme: dark)').addEventListener?.('change', () => {
      window[KEY].schedule();
    });
    // A media query can change fills, and the values a graphic holds.
    window.addEventListener('resize', () => {
      const state = window[KEY];
      state.recheck();
      // A media query can change the page's own colours, which are measured
      // again, and the values a graphic should hold.
      clearTimeout(state.resizing);
      state.resizing = setTimeout(() => state.apply('resize'), 150);
    });
  }

  // Rules changed through the style sheet objects leave no DOM record.
  if (!S.patched) {
    S.patched = true;
    const notice = (prototype, name, rules) => {
      const original = prototype[name];
      if (typeof original !== 'function') return;
      prototype[name] = function (...values) {
        const result = original.apply(this, values);
        const state = window[KEY];
        if (!state.busy && (!rules || this.parentRule)) {
          if (result instanceof Promise) result.then(() => state.schedule(), () => {});
          else state.schedule();
        }
        return result;
      };
    };
    for (const name of ['insertRule', 'deleteRule', 'replace', 'replaceSync']) {
      notice(CSSStyleSheet.prototype, name, false);
    }
    for (const name of ['setProperty', 'removeProperty']) {
      notice(CSSStyleDeclaration.prototype, name, true);
    }
  }

  const watch = () => {
    S.observer = S.observer || new MutationObserver((records) => window[KEY].changed(records));
    S.observer.observe(document, {
      subtree: true, childList: true, characterData: true,
      attributes: true,
    });
  };

  // A style element or style sheet link of the document's own.
  const sheet = (node) =>
    node && !ownStyle(node) && (node.nodeName === 'STYLE' || node.nodeName === 'LINK');

  S.changed = (records) => {
    // A node added or removed with style sheets or a graphic inside it.
    const holds = (node) =>
      sheet(node) ||
      (node instanceof Element && (node.matches('svg') || Boolean(node.querySelector('style, link, svg'))));
    // The root and body may carry the document's own theme: a class, a data
    // attribute or custom properties that expressions were expanded with.
    const top = (node) => node === document.documentElement || node === document.body;
    let whole = false;
    const elements = new Set();
    let any = false;
    for (const record of records) {
      if (record.type === 'attributes') {
        if (record.attributeName.startsWith('data-ai-')) continue;
        any = true;
        // A sheet's href, media or disabled state changes which rules apply,
        // and a change around a graphic can change the values it holds.
        if (top(record.target) || sheet(record.target)) whole = true;
        // A selector can now put a caption over the tinted body.
        else if (page.backdrop && record.attributeName !== 'style') whole = true;
        else if (record.target.querySelector?.('svg')) whole = true;
        // The graphic's own class or attributes can match rules that set the
        // properties it holds; its own style changes need no new pins.
        else if (record.target.matches?.('svg') && record.attributeName !== 'style') whole = true;
        // Only a style attribute holds colours; any other attribute can still
        // change a fill through a selector, such as [aria-selected], which the
        // check below covers.
        else if (record.attributeName === 'style') elements.add(record.target);
      } else if (record.type === 'characterData') {
        any = true;
        whole ||= sheet(record.target.parentNode);
      } else {
        any = true;
        whole ||= sheet(record.target);
        for (const node of [...record.addedNodes, ...record.removedNodes]) {
          whole ||= holds(node);
        }
        for (const node of record.addedNodes) {
          if (!(node instanceof Element)) continue;
          if (page.backdrop) { whole = true; break; }
          if (node.hasAttribute('style')) elements.add(node);
          node.querySelectorAll('[style]').forEach((element) => elements.add(element));
        }
      }
    }
    if (whole) {
      S.schedule();
      return;
    }
    S.observer.disconnect();
    S.busy = true;
    try {
      elements.forEach(touch);
      if (elements.size) {
        const touched = [];
        for (const element of elements) {
          if (element instanceof Element && !element.closest('svg')) {
            touched.push([element.style, null, element]);
          }
        }
        if (touched.length) recontrast(touched, S.scoped);
      }
    } finally {
      S.busy = false;
    }
    S.observer.takeRecords();
    watch();
    // A rule kept for SVG alone that now reaches other elements, as when a
    // paragraph takes a class only SVG text had, is mapped with the rest.
    if (any && (S.kept || []).some((rule) => !graphic(rule))) {
      S.schedule();
      return;
    }
    // A selector such as `.selected + .chart` can change what a graphic
    // inherits from outside its ancestors, so held values are taken again.
    if (any && S.pins) {
      S.schedule();
      return;
    }
    // A changed fill changes which links and code read against it.
    if (any) S.recheck();
  };
  S.apply = apply;

  if (!S.booted) {
    S.booted = true;
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', () => window[KEY].apply(), { once: true });
    } else {
      apply();
    }
    if (document.readyState !== 'complete') {
      window.addEventListener('load', () => window[KEY].apply('load'), { once: true });
    }
  } else if (document.readyState !== 'loading') {
    apply();
  }
})();
