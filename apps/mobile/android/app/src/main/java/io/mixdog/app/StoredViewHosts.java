package io.mixdog.app;

import java.util.HashSet;
import java.util.Locale;
import java.util.Set;

/**
 * Which stored-view key (MixdogViewKeys) a page may use: that of a PC saved with the page's own origin. A key is held under the
 * PC's link in the pairing screen's saved list, {@code <origin>/d/<id>/}, so one id saved with two relays has two keys.
 */
final class StoredViewHosts {
  private StoredViewHosts() {}

  /** Null unless the page's origin has this PC saved; null too while the pairing screen never reported a list. */
  static String keyOf(String pageOrigin, String hostId, Set<String> saved) {
    if (pageOrigin == null || saved == null || hostId == null || hostId.isEmpty()) return null;
    String link = pageOrigin + "/d/" + hostId.toLowerCase(Locale.ROOT) + "/";
    return saved.contains(link) ? link : null;
  }

  static Set<String> forgotten(Set<String> held, Set<String> saved) {
    Set<String> gone = new HashSet<>(held);
    if (saved != null) gone.removeAll(saved);
    return gone;
  }
}
