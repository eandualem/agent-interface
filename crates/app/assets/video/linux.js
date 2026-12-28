// Runs in the player's page on Linux, after player.js. The app checks the
// decoder and duration before starting the video.
(() => {
  const tell = word => window.ipc.postMessage(word);
  const video = document.createElement('video');
  if (!video.canPlayType('video/mp4; codecs="avc1.42E01E"')) tell('undecoded');
  document.addEventListener('loadedmetadata',
    event => tell(`length ${event.target.duration}`), true);
  // Keep GTK feeding the stream even while the video waits for data.
  for (const name of ['play', 'pause', 'ended']) {
    document.addEventListener(name, () => tell(name), true);
  }
})();
