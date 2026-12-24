// Plays the trial through once the page is read, and tells each step with the wall clock
// in milliseconds. ABOUT is set before it.
(() => {
  const now = () => performance.timeOrigin + performance.now();
  const tell = (name, more = {}) => window.ipc.postMessage(JSON.stringify({ name, at: now(), ...more }));
  const rest = time => new Promise(done => setTimeout(done, time));
  const late = (time, what) => rest(time).then(() => { throw new Error(`${what} took over ${time} ms`); });
  const PIECE = 1024 * 1024;

  // The parts stay blobs, which WebKit keeps outside the page's process.
  const whole = async () => {
    const parts = [];
    for (let at = 0; at < ABOUT.size; at += PIECE) {
      const last = Math.min(at + PIECE, ABOUT.size) - 1;
      const answer = await fetch('/file', { headers: { Range: `bytes=${at}-${last}` } });
      if (answer.status !== 206) throw new Error(`status ${answer.status} for ${at}`);
      parts.push(await answer.blob());
    }
    return new Blob(parts, { type: 'video/mp4' });
  };

  const digest = async blob => {
    const bytes = new Uint8Array(await crypto.subtle.digest('SHA-256', await blob.arrayBuffer()));
    return [...bytes].map(byte => byte.toString(16).padStart(2, '0')).join('');
  };

  const play = async video => {
    const picture = () => new Promise(done => video.requestVideoFrameCallback
      ? video.requestVideoFrameCallback((_, frame) => done(frame.mediaTime))
      : video.addEventListener('timeupdate', () => done(video.currentTime), { once: true }));
    let waits = 0;
    video.addEventListener('waiting', () => waits++);
    const failed = new Promise((_, fail) => {
      const look = () => video.error && fail(new Error(`media error ${video.error.code}: ${video.error.message}`));
      video.addEventListener('error', look);
      look(); // It may have failed before anyone listened.
    });
    failed.catch(() => {});
    for (const name of ['loadedmetadata', 'playing', 'timeupdate']) {
      video.addEventListener(name, () => tell(name, { time: video.currentTime }), { once: true });
    }
    // A picture may be shown and never told, so the time going on counts too.
    const first = Promise.race([
      picture().then(() => 'a picture'),
      new Promise(done => video.addEventListener('timeupdate', () => video.currentTime > 0 && done('the time'))),
    ]);
    if (ABOUT.way === 'blob') {
      const blob = await whole();
      tell('there');
      if (ABOUT.brief) {
        await digest(blob).then(is => tell('compared', { same: is === ABOUT.brief }),
          error => tell('compared', { same: String(error) }));
      }
      video.src = URL.createObjectURL(blob);
    }
    if (ABOUT.hangs) {
      // Only playing, a stream is read as far as the place where the reader hangs.
      if (ABOUT.way === 'stream') video.play().catch(() => {});
      return;
    }
    video.play().catch(error => tell('play was refused', { why: String(error) }));
    const by = await Promise.race([first, failed, late(20000, 'the first picture')]);
    tell('first', { by, duration: video.duration });

    const quality = () => video.getVideoPlaybackQuality?.() ?? {};
    const [clock, place, before] = [now(), video.currentTime, quality()];
    waits = 0;
    await Promise.race([rest(ABOUT.brief ? 5000 : 10000), failed]);
    const after = quality();
    tell('played', {
      clock: now() - clock, came: (video.currentTime - place) * 1000, waits,
      shown: after.totalVideoFrames - before.totalVideoFrames,
      dropped: after.droppedVideoFrames - before.droppedVideoFrames,
    });

    for (const part of ABOUT.brief ? [] : [0.8, 0.1, 0.95, 0.4]) {
      const [asked, to] = [now(), part * video.duration];
      video.currentTime = to;
      const there = async () => {
        for (;;) {
          const at = await picture();
          if (at > to - 0.2 && at < to + 3) return at;
        }
      };
      try {
        const at = await Promise.race([there(), failed, late(8000, 'a seek')]);
        tell('seek', { to, shows: at, took: now() - asked });
      } catch (error) {
        tell('seek', { to, took: now() - asked, why: String(error) });
      }
      await rest(500);
    }
    tell('measured');
  };

  addEventListener('DOMContentLoaded', () => {
    const video = document.querySelector('video');
    tell('can', {
      avc: video.canPlayType('video/mp4; codecs="avc1.42E01E"'),
      high: video.canPlayType('video/mp4; codecs="avc1.640028"'),
      aac: video.canPlayType('audio/mp4; codecs="mp4a.40.2"'),
    });
    if (ABOUT.way === 'can') return tell('measured');
    play(video).catch(error => tell('broken', {
      why: String(error), time: video.currentTime, ready: video.readyState,
      pictures: video.getVideoPlaybackQuality?.().totalVideoFrames,
    }));
  });
})();
