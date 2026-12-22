package io.mixdog.app;

import android.Manifest;
import android.content.Context;
import android.content.pm.PackageManager;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioRecord;
import android.media.AudioRecordingConfiguration;
import android.media.AudioTimestamp;
import android.media.MediaRecorder;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.util.Base64;
import androidx.annotation.RequiresApi;
import androidx.core.content.ContextCompat;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.List;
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
 * `mixdognativedictation` events carry `{take, type: "level", level}` per captured block from the
 * first that holds sound (audio is flowing) and `{take, type: "ended"}` when the take ended on its own: the
 * mic failed, another app or a call took the audio, the system silenced the input, or the app left
 * the screen. `stopDictation` then answers what was said until that moment. Other apps' sound is
 * paused for as long as the mic is open.
 */
final class MixdogDictation {
  interface Reply {
    void send(String resultJson);
  }

  interface Events {
    void emit(JSONObject detail);
  }

  private static final int RATE = DictationTake.RATE;
  // 160 ms: a reader held up that long loses nothing.
  private static final int MIN_BUFFER_BYTES = RATE * 2 * 160 / 1000;

  private final Context context;
  private final Events events;
  private final AudioManager audio;
  private final Handler main = new Handler(Looper.getMainLooper());
  private final ExecutorService executor =
      Executors.newSingleThreadExecutor(runnable -> new Thread(runnable, "mixdog-dictation"));
  // Written on the executor only. A take that ended on its own stays until the page asks for it.
  private volatile DictationTake active;
  private volatile boolean offScreen;

  MixdogDictation(Context context, Events events) {
    this.context = context;
    this.events = events;
    this.audio = context.getSystemService(AudioManager.class);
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
    long at = System.nanoTime();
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
                  result = stop(take, at);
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

  /** The app left the screen: Android gives it silence from here on. */
  void onBackground() {
    offScreen = true;
    DictationTake take = active;
    if (take != null) interrupted(take);
  }

  void onForeground() {
    offScreen = false;
  }

  /** The page that owned the take is gone: its mic is released. */
  void reset() {
    try {
      executor.execute(this::discardActive);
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
    discardActive();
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
            Math.max(minimum, MIN_BUFFER_BYTES));
    if (record.getState() != AudioRecord.STATE_INITIALIZED) {
      record.release();
      return false;
    }
    long startedAt = System.nanoTime();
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
    Input input = new Input(record);
    DictationTake[] self = new DictationTake[1];
    DictationTake take =
        new DictationTake(
            id,
            input,
            startedAt,
            record.getBufferSizeInFrames() * 1000L / RATE,
            new DictationTake.Listener() {
              @Override
              public void level(double rms) {
                emit(id, "level", rms);
              }

              @Override
              public void failed() {
                interrupted(self[0]);
              }
            });
    self[0] = take;
    take.start();
    active = take;
    // System calls, made once the reader runs so that no first word waits for them.
    input.watch(() -> interrupted(take));
    if (offScreen) interrupted(take);
    return true;
  }

  /** The take ended on its own (any thread): what was said until now is kept for `stopDictation`. */
  private void interrupted(DictationTake take) {
    long at = System.nanoTime();
    emit(take.id, "ended", -1);
    try {
      executor.execute(
          () -> {
            if (active == take) take.end(at);
          });
    } catch (RejectedExecutionException ignored) {
      // Already closed.
    }
  }

  private String stop(int id, long at) throws Exception {
    DictationTake take = active;
    if (take == null || take.id != id) return "null";
    active = null;
    byte[] pcm = take.end(at);
    if (pcm.length < 2) return "null";
    return new JSONObject()
        .put("data", Base64.encodeToString(wav(pcm), Base64.NO_WRAP))
        .put("mimeType", "audio/wav")
        .toString();
  }

  private boolean cancel(int id) {
    if (active == null || active.id != id) return false;
    discardActive();
    return true;
  }

  private void discardActive() {
    DictationTake take = active;
    active = null;
    if (take != null) take.discard();
  }

  /** The phone's microphone, with the hold on other apps' sound that lasts until its release. */
  private final class Input implements DictationTake.Microphone {
    private final AudioRecord record;
    private AudioManager.OnAudioFocusChangeListener focusListener;
    // An AudioFocusRequest; its class does not exist before Android 8.
    private Object focusRequest;
    // An AudioManager.AudioRecordingCallback of `record`, from Android 10.
    private Object silencing;

    Input(AudioRecord record) {
      this.record = record;
    }

    /** `lost` runs when another app or a call takes the audio, or the system silences the input. */
    void watch(Runnable lost) {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) watchSilencing(lost);
      focusListener =
          change -> {
            if (change == AudioManager.AUDIOFOCUS_LOSS
                || change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT) lost.run();
          };
      // Refused during a call: the take goes on, and ends if its input is silenced.
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) requestFocus();
      else requestFocusBeforeO();
    }

    @RequiresApi(Build.VERSION_CODES.O)
    private void requestFocus() {
      AudioFocusRequest request =
          new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_EXCLUSIVE)
              .setAudioAttributes(
                  new AudioAttributes.Builder()
                      .setUsage(AudioAttributes.USAGE_ASSISTANT)
                      .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                      .build())
              .setOnAudioFocusChangeListener(focusListener, main)
              .build();
      focusRequest = request;
      audio.requestAudioFocus(request);
    }

    @SuppressWarnings("deprecation")
    private void requestFocusBeforeO() {
      audio.requestAudioFocus(
          focusListener,
          AudioManager.STREAM_MUSIC,
          AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_EXCLUSIVE);
    }

    @RequiresApi(Build.VERSION_CODES.Q)
    private void watchSilencing(Runnable lost) {
      AudioManager.AudioRecordingCallback callback =
          new AudioManager.AudioRecordingCallback() {
            @Override
            public void onRecordingConfigChanged(List<AudioRecordingConfiguration> configs) {
              for (AudioRecordingConfiguration config : configs) {
                if (config.isClientSilenced()) {
                  lost.run();
                  return;
                }
              }
            }
          };
      silencing = callback;
      record.registerAudioRecordingCallback(main::post, callback);
      // The callback tells changes only.
      AudioRecordingConfiguration current = record.getActiveRecordingConfiguration();
      if (current != null && current.isClientSilenced()) lost.run();
    }

    @Override
    public int read(byte[] block) {
      return record.read(block, 0, block.length);
    }

    @Override
    public DictationTake.Position position() {
      if (Build.VERSION.SDK_INT < Build.VERSION_CODES.N) return null;
      AudioTimestamp timestamp = new AudioTimestamp();
      if (record.getTimestamp(timestamp, AudioTimestamp.TIMEBASE_MONOTONIC) != AudioRecord.SUCCESS)
        return null;
      return new DictationTake.Position(timestamp.framePosition, timestamp.nanoTime);
    }

    @Override
    public void stop() {
      try {
        record.stop();
      } catch (IllegalStateException ignored) {
        // Already stopped.
      }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void release() {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && silencing != null)
        record.unregisterAudioRecordingCallback((AudioManager.AudioRecordingCallback) silencing);
      record.release();
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && focusRequest != null)
        audio.abandonAudioFocusRequest((AudioFocusRequest) focusRequest);
      else if (focusListener != null) audio.abandonAudioFocus(focusListener);
    }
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
