// Runs in the player's page on Linux, after player.js. It tells the app what
// only WebKitGTK has to be asked: whether the system can decode the video,
// and how long it takes it to be. The app starts it once it has heard that.
(() => {
  const tell = word => window.ipc.postMessage(word);
  const video = document.createElement('video');
  if (!video.canPlayType('video/mp4; codecs="avc1.42E01E"')) tell('undecoded');
  document.addEventListener('loadedmetadata',
    event => tell(`length ${event.target.duration}`), true);
})();
