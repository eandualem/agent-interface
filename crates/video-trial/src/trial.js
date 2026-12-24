// Plays the trial through once the page is read, and tells each step with the wall clock
// in milliseconds. ABOUT is set before it.
(() => {
  const now = () => performance.timeOrigin + performance.now();
  const tell = (name, more = {}) => window.ipc.postMessage(JSON.stringify({ name, at: now(), ...more }));
  const rest = time => new Promise(done => setTimeout(done, time));
  const PIECE = 1024 * 1024;

  // When `yes` came true, or null when it had not by `limit`.
  const when = async (yes, limit) => {
    while (now() < limit) {
      if (yes()) return now();
      await rest(10);
    }
    return null;
  };

  // How long the page did nothing else at the longest, from here until that is asked for.
  const standstill = () => {
    let [last, longest] = [now(), 0];
    const look = () => {
      const at = now();
      [last, longest] = [at, Math.max(longest, at - last)];
    };
    const timer = setInterval(look, 5);
    return () => {
      clearInterval(timer);
      look();
      return longest;
    };
  };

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

  const address = blob => new Promise((done, fail) => {
    const reader = new FileReader();
    reader.onload = () => done(reader.result);
    reader.onerror = () => fail(reader.error);
    reader.readAsDataURL(blob);
  });

  const play = async video => {
    const quality = () => video.getVideoPlaybackQuality?.() ?? {};
    const shown = () => quality().totalVideoFrames ?? 0;
    let waits = 0;
    video.addEventListener('waiting', () => {
      waits++;
      tell('waiting', { time: video.currentTime });
    });
    let going = false;
    video.addEventListener('timeupdate', () => going ||= video.currentTime > 0);
    const failed = new Promise((_, fail) => {
      const look = () => video.error && fail(new Error(`media error ${video.error.code}: ${video.error.message}`));
      video.addEventListener('error', look);
      look(); // It may have failed before anyone listened.
    });
    failed.catch(() => {});
    const unlessFailed = work => Promise.race([failed, work]);
    for (const name of ['loadedmetadata', 'playing']) {
      video.addEventListener(name, () => tell(name), { once: true });
    }

    let stood = standstill();
    if (ABOUT.way === 'data') {
      const blob = await whole();
      tell('there');
      stood();
      stood = standstill();
      const made = await address(blob);
      tell('made', { length: made?.length, stood: stood() });
      stood = standstill();
      video.src = made;
    }
    if (ABOUT.way === 'metadata' || ABOUT.way === 'whole') {
      if (!await unlessFailed(when(() => video.readyState > 0, now() + 30000))) throw new Error('no metadata within 30 s');
    }
    if (ABOUT.way === 'loop') video.addEventListener('playing', () => { video.loop = false; }, { once: true });
    video.play().catch(error => tell('play was refused', { why: String(error) }));
    // Only playing, a stream is read as far as the place where the reader hangs.
    if (ABOUT.hangs) return;
    const limit = now() + 20000;
    const [picture, time] = await unlessFailed(Promise.all([when(() => shown() > 0, limit), when(() => going, limit)]));
    // A fragmented file may not say its length, or say it late.
    const length = Math.abs(video.duration - ABOUT.seconds) < 1 ? video.duration : ABOUT.seconds;
    tell('first', { picture, time, stood: stood(), length, told: String(video.duration) });
    if (!picture && !time) throw new Error('neither a picture nor the time going on within 20 s');

    if (ABOUT.way === 'whole') {
      const [clock, place] = [now(), video.currentTime];
      tell('plays on');
      const ended = await unlessFailed(when(() => video.ended, clock + (length - place) * 1500 + 10000));
      const all = quality();
      tell('played', {
        clock: (ended ?? now()) - clock, came: (video.currentTime - place) * 1000, waits,
        shown: all.totalVideoFrames, dropped: all.droppedVideoFrames,
      });
      tell('ends', { took: ended && ended - clock, time: video.currentTime });
      tell('look', { what: 'end' });
      await rest(1000);
      return tell('measured', { told: String(video.duration) });
    }

    await unlessFailed(rest(1000));
    // From the second on, the 40 s below stay within one of the copies the clip is made of.
    for (const [what, part] of [['seek-1', 0.8], ['seek-2', 0.42]]) {
      const to = part * length;
      let done = false;
      video.addEventListener('seeked', () => done = true, { once: true });
      const asked = now();
      tell('seeking');
      video.currentTime = to;
      const limit = asked + 8000;
      const seeked = await unlessFailed(when(() => done, limit));
      const [had, from] = [shown(), video.currentTime];
      const goes = () => video.currentTime > Math.max(from, to - 0.2) && video.currentTime < to + 3;
      const [picture, time] = await unlessFailed(Promise.all([when(() => shown() > had, limit), when(goes, limit)]));
      const took = at => at && at - asked;
      tell('seek', { to, seeked: took(seeked), picture: took(picture), time: took(time) });
      await unlessFailed(rest(1000));
      tell('look', { what, time: video.currentTime });
      await unlessFailed(rest(1000));
    }

    const [clock, place, before] = [now(), video.currentTime, quality()];
    waits = 0;
    tell('plays on');
    await unlessFailed(rest(40000));
    const after = quality();
    tell('played', {
      clock: now() - clock, came: (video.currentTime - place) * 1000, waits,
      shown: after.totalVideoFrames - before.totalVideoFrames,
      dropped: after.droppedVideoFrames - before.droppedVideoFrames,
    });

    // The video has to end like any other.
    const end = new Promise(done => video.addEventListener('ended', () => done(now()), { once: true }));
    const last = now();
    tell('seeking');
    video.currentTime = length - 2;
    const ended = await unlessFailed(Promise.race([end, rest(10000)]));
    tell('ends', { took: ended ? ended - last : null, time: video.currentTime, loop: video.loop });
    // Its controls show, and with them the length a person sees.
    tell('look', { what: 'end' });
    await rest(1000);
    tell('measured', { told: String(video.duration) });
  };

  addEventListener('DOMContentLoaded', () => {
    const video = document.querySelector('video');
    play(video).catch(error => tell('broken', {
      why: String(error), time: video.currentTime, ready: video.readyState,
      pictures: video.getVideoPlaybackQuality?.().totalVideoFrames,
    }));
  });
})();
