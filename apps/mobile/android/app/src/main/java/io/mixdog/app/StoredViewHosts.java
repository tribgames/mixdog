package io.mixdog.app;

import java.util.HashSet;
import java.util.Locale;
import java.util.Set;

/** Which PCs may have a stored-view key (MixdogViewKeys): those in the pairing screen's saved list, by their id in any case. */
final class StoredViewHosts {
  private StoredViewHosts() {}

  static String normalize(String hostId) {
    return hostId == null ? "" : hostId.toLowerCase(Locale.ROOT);
  }

  /** False too while the pairing screen never reported a list. */
  static boolean isSaved(String hostId, Set<String> saved) {
    if (saved == null || normalize(hostId).isEmpty()) return false;
    for (String id : saved) if (normalize(id).equals(normalize(hostId))) return true;
    return false;
  }

  static Set<String> forgotten(Set<String> held, Set<String> saved) {
    Set<String> gone = new HashSet<>();
    for (String id : held) if (!isSaved(id, saved)) gone.add(id);
    return gone;
  }
}
