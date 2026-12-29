/** Of the page bridge's script (page-fetch-bridge.ts), in whose scope it runs: a player's address whose file comes piece by piece as
 *  it is played (remote-media-stream.ts). `mediaRequest` and `request` are the bridge's. Plain ES5. */
export const PAGE_MEDIA_SOURCE = `
  // Seconds held ahead of the place shown: of a player nobody started only enough to show its first picture and start at once.
  var WAITING_AHEAD = 2;
  var PLAYING_AHEAD = 30;
  // Seconds kept behind it once the browser holds no more, and where even those are too many.
  var KEPT_BEHIND = 10;
  var LEAST_BEHIND = 1;
  // With so many ahead a full buffer is played on from first.
  var LEAST_AHEAD = 1;
  function playerOf(element) {
    var name = element.localName;
    if (name === 'audio' || name === 'video') return element;
    var parent = name === 'source' && element.parentNode;
    return parent && (parent.localName === 'audio' || parent.localName === 'video') ? parent : null;
  }
  // The whole of the file \`ref\` takes the place of its stream \`url\`, from where that was; \`refused\` when it cannot.
  function playWhole(player, ref, url, refused) {
    var time = player.currentTime;
    var playing = !player.paused;
    var entry = objectUrl(ref);
    entry.claims += 1;
    entry.result.then(function (result) {
      entry.claims -= 1;
      if (player.currentSrc !== url) return;
      if (!result.url) { refused(); return; }
      player.addEventListener('loadedmetadata', function () {
        player.currentTime = time;
        if (playing) player.play();
      }, { once: true });
      player.src = result.url;
      entry.player = player;
    });
  }
  function feed(player, source, ref, opened, url) {
    var buffer;
    // The piece after the last one that came, and the time that one ends at.
    var cursor = 0;
    var tail = 0;
    // The last place asked for by time: one that is not there although it came is passed over.
    var located = -1;
    var asking = false;
    var closed = false;
    var played = false;
    var turn = 0;
    // What was held when room was last made in vain.
    var crowded = '';
    var queue = [];
    var listened = ['timeupdate', 'play', 'waiting', 'seeking'];
    // The end of what is held from \`time\` on, or -1 when nothing is.
    function reachedFrom(time) {
      for (var index = 0; index < buffer.buffered.length; index += 1) {
        if (buffer.buffered.start(index) <= time + 0.2 && time <= buffer.buffered.end(index)) return buffer.buffered.end(index);
      }
      return -1;
    }
    function fail() {
      if (closed) return;
      close();
      playWhole(player, ref, url, function () {
        if (source.readyState === 'open' && !buffer.updating) source.endOfStream('network');
      });
    }
    // The browser holds no more: what is farthest from the place shown goes, on whichever side that is. With enough ahead to play on
    // the next piece waits for that; with nothing to let go of there is no going on.
    function makeRoom() {
      var held = buffer.buffered;
      var spans = '';
      var time = player.currentTime;
      var reached = reachedFrom(time);
      var apart = -1;
      for (var index = 0; index < held.length; index += 1) {
        spans += held.start(index) + '-' + held.end(index) + ' ';
        if (apart < 0 && held.start(index) > Math.max(reached, time) + 0.2) apart = held.start(index);
      }
      if (!held.length || spans === crowded) { fail(); return; }
      var first = held.start(0);
      var last = held.end(held.length - 1);
      if (apart >= 0 && (last - time > time - first || time - first <= KEPT_BEHIND)) { crowded = spans; buffer.remove(apart, last); }
      else if (time - first > KEPT_BEHIND) { crowded = spans; buffer.remove(0, time - KEPT_BEHIND); }
      else if (reached - time > LEAST_AHEAD) return;
      else if (time - first > LEAST_BEHIND) { crowded = spans; buffer.remove(0, time - LEAST_BEHIND); }
      else fail();
    }
    function append() {
      if (closed || buffer.updating || !queue.length) return;
      try {
        buffer.appendBuffer(queue[0]);
        queue.shift();
        crowded = '';
      } catch (error) {
        if (error.name === 'QuotaExceededError') makeRoom();
        else fail();
      }
    }
    // What the player lacks next: the piece after the last, or the place it was moved to. A file that cannot be entered midway is
    // read on until that place is reached, and from its start again for one let go of.
    function wanted() {
      var time = player.currentTime;
      var reached = reachedFrom(time);
      if (reached >= 0 && reached - time >= (played ? PLAYING_AHEAD : WAITING_AHEAD)) return null;
      if (!opened.duration) {
        if (cursor !== null) return { cursor: cursor };
        if (reached >= 0 || located === time) return null;
        located = time;
        return { cursor: 0 };
      }
      var place = reached < 0 ? time : reached;
      if (place >= opened.duration - 0.1) return null;
      if (place !== located && Math.abs(place - tail) > 0.5) {
        located = place;
        return { time: place };
      }
      return cursor === null ? null : { cursor: cursor };
    }
    function ask() {
      if (closed || asking || queue.length || buffer.updating) return;
      var at = wanted();
      if (!at) return;
      asking = true;
      var asked = (turn += 1);
      request(ref, null, null, 'media', at).then(function (reply) {
        asking = false;
        if (closed || asked !== turn) { ask(); return; }
        if (!reply.ok) { fail(); return; }
        cursor = reply.next;
        tail = reply.to || 0;
        queue.push(reply.body);
        append();
      });
    }
    function moved(event) {
      if (event.type === 'play') played = true;
      // What is on its way is of the place left.
      if (event.type === 'seeking' && opened.duration && reachedFrom(player.currentTime) < 0) turn += 1;
      append();
      ask();
    }
    function close() {
      closed = true;
      queue = [];
      listened.forEach(function (type) { player.removeEventListener(type, moved); });
    }
    source.addEventListener('sourceclose', close);
    try {
      buffer = source.addSourceBuffer(opened.mime);
      if (opened.duration) source.duration = opened.duration;
    } catch (error) {
      source.endOfStream('decode');
      return;
    }
    buffer.addEventListener('error', fail);
    buffer.addEventListener('updateend', function () {
      append();
      if (!closed && cursor === null && !queue.length && !buffer.updating && source.readyState === 'open') source.endOfStream();
      ask();
    });
    played = !player.paused || player.autoplay;
    listened.forEach(function (type) { player.addEventListener(type, moved); });
    if (opened.body && opened.body.byteLength) queue.push(opened.body);
    append();
    ask();
  }
  // iPhones have the managed one alone.
  var MediaStreamSource = window.MediaSource || window.ManagedMediaSource;
  // The address of the file \`ref\` for \`element\`: a stream of it, or all of it where it cannot be one.
  function playerUrl(ref, element) {
    var entry = { claims: 0, result: null };
    entry.result = mediaRequest(ref, null, 'media').then(function (opened) {
      if (!opened.ok) return objectUrl(ref).result;
      var source = new MediaStreamSource();
      var url = URL.createObjectURL(source);
      // A managed source opens only in a player that plays nowhere else.
      if (!window.MediaSource && playerOf(element)) playerOf(element).disableRemotePlayback = true;
      source.addEventListener('sourceopen', function () {
        URL.revokeObjectURL(url);
        var player = playerOf(element);
        if (player) feed(player, source, ref, opened, url);
      }, { once: true });
      return { url: url };
    });
    return entry;
  }
`;
