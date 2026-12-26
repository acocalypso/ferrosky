# Frames of a camera

A normal picture is a job: `POST /imaging/captures`, and Ferrosky saves, analyses and shows it. That is
right for exposures of seconds and minutes. A plugin that needs many pictures per second, for planets,
focusing or measurements, opens a frame stream instead: the camera runs without a pause, and the
frames arrive through shared memory, without files, network or JSON.

## Permission

```toml
scope = "control"

[permissions]
devices = ["camera"]     # "guider" for the guide camera
frameStream = true
```

## Reading

```rust,no_run
use std::time::Duration;
use ferrosky_plugin::{Failure, FrameRequest, Host};

async fn brightest(host: &Host) -> Result<u16, Failure> {
    let mut request = FrameRequest::new(Duration::from_millis(5));
    request.gain = Some(200);
    request.region = Some((800, 600, 640, 480)); // left, top, width, height
    let mut stream = host.open_frames(request).await?;

    let mut brightest = 0;
    for _ in 0..100 {
        let Some(frame) = stream.next().await else {
            let reason = stream.error().unwrap_or_else(|| "The stream was stopped.".into());
            return Err(Failure::new(reason));
        };
        brightest = brightest.max(frame.pixels.iter().copied().max().unwrap_or(0));
    }
    Ok(brightest)
} // The stream is dropped here; the camera is free a moment later.
```

| `FrameRequest` | Meaning |
| --- | --- |
| `exposure` | exposure time of a frame |
| `guide_camera` | the guide camera instead of the imaging camera |
| `gain` | unchanged without it |
| `offset` | camera offset, unchanged without it |
| `usb_limit` | USB limit of the camera, unchanged without it |
| `binning` | 1 without it |
| `region` | part of the sensor in **binned** pixels; the whole sensor without it. A small region is much faster |

`offset` and `usb_limit` need Ferrosky 0.2.18; an older one ignores them. A camera that cannot set one of them
ends the stream with an error. After the stream, the camera has its earlier gain, offset, USB limit and
binning again. There is no setting for the bit depth: the camera delivers what `bit_depth` says.

`frame.pixels` has `u16` values row by row. `frame.info` has:

| Field | Meaning |
| --- | --- |
| `seq` | number of the frame, from 1. A gap means lost frames |
| `timestamp_ns` | start of the exposure, nanoseconds since 1970 (UTC) |
| `exposure_ns` | exposure time in nanoseconds |
| `width`, `height` | size; take it from here, not from the request |
| `roi_x`, `roi_y` | position on the sensor, in binned pixels |
| `bit_depth` | significant bits of a pixel |
| `sensor_type` | 0 monochrome, 1 colour, 2 RGGB, 6 BGGR, 7 GBRG, 8 GRBG; the rest is in the documentation of `ferrosky-framering` |
| `bayer_offset` | offset of the colour pattern (x, y). It describes the pixels as delivered, so it already includes the position of the region: do not add `roi_x` and `roi_y` again |

## What happens to the rest of Ferrosky

The camera belongs to the plugin until the stream has ended. Captures, sequences and guiding get "in
use" meanwhile. The user sees the stream among the jobs and can end it: then `next()` returns `None` and
`error()` returns `None`.

**When the camera is free again.** Dropping the stream asks Ferrosky to end it, and the camera stops a moment
later. Code that opens the next stream or starts a capture at once can be refused with `resource-busy`. Use
`close()`, which returns when the camera is free:

```rust,no_run
use std::time::Duration;
use ferrosky_plugin::{Failure, FrameRequest, Host};

async fn two_streams(host: &Host) -> Result<(), Failure> {
    let stream = host.open_frames(FrameRequest::new(Duration::from_millis(5))).await?;
    stream.close().await?;
    let mut long = FrameRequest::new(Duration::from_millis(500));
    long.offset = Some(20);
    host.open_frames(long).await?.close().await
}
```

(With Ferrosky before 0.2.18, `close()` returns a few microseconds before the camera is released.)

`open_frames` fails when the camera is not connected, is in use, or the permission is missing. The
text of the failure is meant for the user, and `Failure::reason()` is stable: `plugin-permission-denied`,
`device-not-connected`, `resource-busy`, `invalid-request`, `frame-stream-memory`, `shutting-down` or
`device-error` (also other ids of a camera driver). `FrameStream::reason()` says the same about a stream that
ended with an error.

Cameras with a video mode in their driver run in it. All others repeat single exposures, which is
slower but works the same.

## Being fast enough

Ferrosky never waits for a plugin. The memory holds a few frames (8 without another setting of the user);
whoever is slower than the camera for longer than that loses the oldest ones.

- `stream.dropped()` counts all lost frames: `missed()` plus `lost()`. `missed()` are frames that were
  overwritten because your plugin was too slow. `lost()` are frames that Ferrosky could not put into the memory
  in time, because the computer was too busy. Frames that the camera or its driver lose by themselves are not
  counted. With Ferrosky before 0.2.18 everything counts as `missed()`. Show the number, or your users will
  find out from the result.
- A frame is valid until the next `next()`. Copy it or be done with it by then. To keep frames, for example
  for a recording, read them with `next_into(&mut buffer)`: it copies once, into your own buffer, whose memory
  you can use again.
- Do not compute or write files inside the reading loop. Hand the frame to a thread through a
  **bounded** queue, and reuse the buffers instead of allocating new ones.
- Try it on the slowest computer you support. On a Raspberry Pi 5 the disk is often the limit.

In another language, read the memory as described in
[`crates/framering/src/lib.rs`](../../crates/framering/src/lib.rs).
