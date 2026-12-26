(function () {
  if (window.parent === window) return;
  var contexts = [];
  var players = [];
  function alive() {
    return players.map(function (one) { return one.deref(); }).filter(Boolean);
  }
  function note(owner, method, keep) {
    var proto = window[owner] && window[owner].prototype;
    var original = proto && proto[method];
    if (typeof original !== 'function') return;
    proto[method] = function () {
      keep(this);
      return original.apply(this, arguments);
    };
  }
  function keepContext(node) {
    if (contexts.indexOf(node.context) < 0) contexts.push(node.context);
  }
  note('AudioNode', 'connect', keepContext);
  note('AudioScheduledSourceNode', 'start', keepContext);
  note('AudioBufferSourceNode', 'start', keepContext);
  note('HTMLMediaElement', 'play', function (player) {
    var known = alive();
    if (known.indexOf(player) >= 0) return;
    players = known.concat(player).map(function (one) { return new WeakRef(one); });
  });
  Object.defineProperty(window, '__mixdogVisualizeEarlySound', {
    value: function () { return { contexts: contexts.slice(), players: alive() }; }
  });
})();