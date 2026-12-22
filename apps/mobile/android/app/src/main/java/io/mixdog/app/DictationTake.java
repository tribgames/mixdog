package io.mixdog.app;

import java.io.ByteArrayOutputStream;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * One dictation take: reads a microphone until the moment the take ended (pure JDK). What is said
 * reaches `read` later than it was said, by the depth of the input pipeline, so an ended take goes
 * on reading up to the frame the microphone was capturing at that moment.
 */
final class DictationTake {
  static final int RATE = 16_000;
  private static final int BLOCK_BYTES = RATE / 25 * 2;
  // The page stops a take at 120 s; this only bounds memory when it never does.
  private static final int MAX_BYTES = RATE * 2 * 130;
  // An input still opening can deliver digital zeros, which no live microphone does; one that delivers
  // nothing else for this long (1.5 s) is taken as it is.
  private static final int MAX_ZERO_FRAMES = RATE * 3 / 2;

  /** 16 kHz mono PCM16. Times are `System.nanoTime()`. */
  interface Microphone {
    /** Blocks until the block is full or the microphone stopped; negative once it failed. */
    int read(byte[] block);

    /** Which frame of the stream was captured when, or null while the microphone cannot say. */
    Position position();

    /** Ends the capture; a blocked `read` returns. */
    void stop();

    void release();
  }

  static final class Position {
    final long frame;
    final long nanos;

    Position(long frame, long nanos) {
      this.frame = frame;
      this.nanos = nanos;
    }
  }

  /** Both are called on the reading thread. */
  interface Listener {
    /** Per block read, from the first that holds sound: a quiet room's counts, digital zeros do not. */
    void level(double rms);

    void failed();
  }

  final int id;
  private final Microphone microphone;
  private final long startedAt;
  private final long bufferMs;
  private final Listener listener;
  private final ByteArrayOutputStream pcm = new ByteArrayOutputStream();
  private final CountDownLatch read = new CountDownLatch(1);
  private final Thread reader = new Thread(this::capture, "mixdog-dictation-capture");
  private volatile long framesRead;
  private volatile long endedAt;
  private volatile boolean ended;
  private volatile boolean stopped;
  private boolean closed;

  /**
   * `startedAt`: a moment no later than the start of the capture. `bufferMs`: how much audio the
   * microphone's own buffer holds.
   */
  DictationTake(int id, Microphone microphone, long startedAt, long bufferMs, Listener listener) {
    this.id = id;
    this.microphone = microphone;
    this.startedAt = startedAt;
    this.bufferMs = bufferMs;
    this.listener = listener;
  }

  void start() {
    reader.start();
  }

  /**
   * The take ended at `at`: answers all it holds up to then, the microphone released. Later calls
   * answer the same.
   */
  byte[] end(long at) {
    if (!closed) {
      endedAt = at;
      ended = true;
      try {
        long seen = framesRead;
        // A live microphone fills its buffer in this time; one that delivered nothing has stopped.
        while (!read.await(bufferMs, TimeUnit.MILLISECONDS)) {
          long now = framesRead;
          if (now == seen) break;
          seen = now;
        }
      } catch (InterruptedException e) {
        Thread.currentThread().interrupt();
      }
      close();
    }
    return pcm.toByteArray();
  }

  /** Ends the take at once; nothing more is read. */
  void discard() {
    if (!closed) close();
  }

  private void close() {
    closed = true;
    stopped = true;
    try {
      microphone.stop();
      reader.join();
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
    } finally {
      microphone.release();
    }
  }

  private void capture() {
    byte[] block = new byte[BLOCK_BYTES];
    boolean failed = false;
    boolean flowing = false;
    try {
      while (!stopped && !(ended && framesRead >= framesUntil(endedAt))) {
        int length = microphone.read(block);
        if (length < 0) {
          failed = !stopped;
          break;
        }
        if (length == 0) continue;
        if (pcm.size() < MAX_BYTES) pcm.write(block, 0, length);
        framesRead += length / 2;
        double level = rms(block, length);
        flowing = flowing || level > 0 || framesRead >= MAX_ZERO_FRAMES;
        if (flowing) listener.level(level);
      }
    } finally {
      read.countDown();
    }
    if (failed) listener.failed();
  }

  /** How many frames of the stream had been captured at `at`. */
  private long framesUntil(long at) {
    long sinceStart = frames(at - startedAt);
    Position known = microphone.position();
    return known == null ? sinceStart : Math.min(sinceStart, known.frame + frames(at - known.nanos));
  }

  private static long frames(long nanos) {
    return (long) Math.ceil(nanos * (double) RATE / 1e9);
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
}
