package io.mixdog.app;

import android.Manifest;
import android.content.Context;
import android.content.pm.PackageManager;
import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.MediaRecorder;
import android.util.Base64;
import androidx.core.content.ContextCompat;
import java.io.ByteArrayOutputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.RejectedExecutionException;
import org.json.JSONObject;

/**
 * The composer's dictation recorder (renderer native-dictation.ts). The WebView's getUserMedia
 * switches the phone into voice-call audio mode before it opens a processed input, which takes up
 * to seconds, and every word said meanwhile was lost; an AudioRecord captures from the tap.
 *
 * <p>Calls (JSON replies): `startDictation {take}` → true once capturing (false: no permission or
 * no mic; the page then uses getUserMedia), `stopDictation {take}` → `{data, mimeType}` (16 kHz
 * mono PCM16 WAV, base64) or null without audio, `cancelDictation {take}` → true. While capturing,
 * `mixdognativedictation` events carry `{take, type: "level", level}` per captured block (the
 * first one means audio is flowing) and `{take, type: "ended"}` when the mic stops on its own.
 */
final class MixdogDictation {
  interface Reply {
    void send(String resultJson);
  }

  interface Events {
    void emit(JSONObject detail);
  }

  private static final int RATE = 16_000;
  private static final int BLOCK_BYTES = RATE / 25 * 2;
  // The page stops a take at 120 s; this only bounds memory when it never does.
  private static final int MAX_BYTES = RATE * 2 * 130;

  private static final class Take {
    final int id;
    final AudioRecord record;
    final ByteArrayOutputStream pcm = new ByteArrayOutputStream();
    volatile boolean running = true;
    Thread reader;

    Take(int id, AudioRecord record) {
      this.id = id;
      this.record = record;
    }
  }

  private final Context context;
  private final Events events;
  private final ExecutorService executor =
      Executors.newSingleThreadExecutor(runnable -> new Thread(runnable, "mixdog-dictation"));
  // Touched on the executor only.
  private Take active;

  MixdogDictation(Context context, Events events) {
    this.context = context;
    this.events = events;
  }

  static boolean handles(String method) {
    switch (method) {
      case "startDictation":
      case "stopDictation":
      case "cancelDictation":
        return true;
      default:
        return false;
    }
  }

  /** `reply` receives the JSON result off the UI thread; the call never throws. */
  void handle(String method, JSONObject args, Reply reply) {
    int take = args.optInt("take", -1);
    try {
      executor.execute(
          () -> {
            String result;
            try {
              switch (method) {
                case "startDictation":
                  result = start(take) ? "true" : "false";
                  break;
                case "stopDictation":
                  result = stop(take);
                  break;
                default:
                  result = cancel(take) ? "true" : "false";
              }
            } catch (Exception e) {
              result = "null";
            }
            reply.send(result);
          });
    } catch (RejectedExecutionException e) {
      reply.send("null");
    }
  }

  /** The page that owned the take is gone: its mic is released. */
  void reset() {
    try {
      executor.execute(
          () -> {
            if (active != null) finish(active);
            active = null;
          });
    } catch (RejectedExecutionException ignored) {
      // Already closed.
    }
  }

  void close() {
    reset();
    executor.shutdown();
  }

  private boolean start(int id) {
    if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO)
        != PackageManager.PERMISSION_GRANTED) return false;
    if (active != null) finish(active);
    active = null;
    int minimum =
        AudioRecord.getMinBufferSize(
            RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT);
    if (minimum <= 0) return false;
    AudioRecord record =
        new AudioRecord(
            MediaRecorder.AudioSource.VOICE_RECOGNITION,
            RATE,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
            Math.max(minimum, BLOCK_BYTES * 4));
    if (record.getState() != AudioRecord.STATE_INITIALIZED) {
      record.release();
      return false;
    }
    try {
      record.startRecording();
    } catch (IllegalStateException e) {
      record.release();
      return false;
    }
    if (record.getRecordingState() != AudioRecord.RECORDSTATE_RECORDING) {
      record.release();
      return false;
    }
    Take take = new Take(id, record);
    take.reader = new Thread(() -> capture(take), "mixdog-dictation-capture");
    take.reader.start();
    active = take;
    return true;
  }

  private void capture(Take take) {
    byte[] block = new byte[BLOCK_BYTES];
    while (take.running) {
      int read = take.record.read(block, 0, block.length);
      if (read < 0) {
        if (take.running) emit(take.id, "ended", -1);
        return;
      }
      if (read == 0) continue;
      if (take.pcm.size() < MAX_BYTES) take.pcm.write(block, 0, read);
      emit(take.id, "level", rms(block, read));
    }
  }

  private String stop(int id) throws Exception {
    Take take = active;
    if (take == null || take.id != id) return "null";
    active = null;
    byte[] pcm = finish(take);
    if (pcm.length < 2) return "null";
    return new JSONObject()
        .put("data", Base64.encodeToString(wav(pcm), Base64.NO_WRAP))
        .put("mimeType", "audio/wav")
        .toString();
  }

  private boolean cancel(int id) {
    if (active == null || active.id != id) return false;
    finish(active);
    active = null;
    return true;
  }

  private static byte[] finish(Take take) {
    take.running = false;
    try {
      take.record.stop();
    } catch (IllegalStateException ignored) {
      // Never started or already stopped.
    }
    try {
      take.reader.join();
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
    }
    take.record.release();
    return take.pcm.toByteArray();
  }

  private void emit(int take, String type, double level) {
    try {
      JSONObject detail = new JSONObject().put("take", take).put("type", type);
      if (level >= 0) detail.put("level", level);
      events.emit(detail);
    } catch (Exception ignored) {
      // The page is gone.
    }
  }

  /** Same scale as the page's own meter: RMS of samples in [-1, 1]. */
  private static double rms(byte[] block, int length) {
    int samples = length / 2;
    if (samples == 0) return 0;
    double sum = 0;
    for (int i = 0; i + 1 < length; i += 2) {
      double sample = (short) ((block[i] & 0xff) | (block[i + 1] << 8)) / 32768.0;
      sum += sample * sample;
    }
    return Math.sqrt(sum / samples);
  }

  /**
   * 16 kHz mono PCM16 in a WAV container, lossless for the host's local speech model: a codec's
   * artifacts cost it words, and 120 s is still under 4 MB.
   */
  private static byte[] wav(byte[] pcm) {
    int length = pcm.length & ~1;
    ByteBuffer out = ByteBuffer.allocate(44 + length).order(ByteOrder.LITTLE_ENDIAN);
    out.put(new byte[] {'R', 'I', 'F', 'F'}).putInt(36 + length);
    out.put(new byte[] {'W', 'A', 'V', 'E', 'f', 'm', 't', ' '}).putInt(16);
    out.putShort((short) 1).putShort((short) 1).putInt(RATE).putInt(RATE * 2);
    out.putShort((short) 2).putShort((short) 16);
    out.put(new byte[] {'d', 'a', 't', 'a'}).putInt(length);
    out.put(pcm, 0, length);
    return out.array();
  }
}
