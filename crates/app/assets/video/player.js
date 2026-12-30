// Runs in the player's page before it is read. It tells the app one of the
// words `Word` in player/page.rs names, and nothing else.
(() => {
  const tell = word => window.ipc.postMessage(word);
  const filling = () => {
    const video = document.querySelector('video');
    return Boolean(document.fullscreenElement || document.webkitFullscreenElement
      || video?.webkitDisplayingFullscreen && video.webkitPresentationMode !== 'picture-in-picture');
  };
  let was = false;
  const look = () => {
    const now = filling();
    if (now !== was) tell(now ? 'full' : 'inline');
    was = now;
  };
  // While they are captured, since most of them do not bubble.
  const on = (name, act) => document.addEventListener(name, act, true);
  on('fullscreenchange', look);
  on('webkitfullscreenchange', look);
  on('webkitpresentationmodechanged', look);
  on('error', event => { if (event.target instanceof HTMLVideoElement) tell('failed'); });
  on('pointerdown', () => tell('pressed'));
  // WebKit says the second one a few times a second while the video plays, and
  // once more as it pauses, ends or has moved.
  for (const name of ['seeking', 'timeupdate']) {
    on(name, event => tell(`at ${event.target.currentTime}`));
  }
  // Filling the screen, the video has Escape to itself.
  on('keydown', event => {
    if (event.key === 'Escape' && !event.repeat && !filling()) tell('escape');
  });
})();
