# The clips `media_ffmpeg`'s tests decode

Short clips, taken out of their container (the crate reads none), and what an
`ffmpeg` of another build decodes each to.

- `<name>.packets`: little-endian `u32`s for the codec (0 H.264, 1 VP9, 2 AAC,
  3 Opus), the sample rate, the channels, the length of the extradata and the
  count of the packets; the extradata; then each packet, its length (`u32`)
  before its bytes.
- `<name>.s16`: a sound's samples, 16 bits, the channels' in turn, with those
  the container says to leave out at the start.
- `expected.txt`: a line for each clip. A video's pictures and the FNV-1a 64 of
  their planes, row by row; a sound's samples per channel.

| Clip | What it is |
| --- | --- |
| `h264`, `vp9`, `aac`, `opus` | One of each format: 24 pictures or 0.4 seconds. `h264` has B-frames and a height that is cropped; `vp9` has odd sides |
| `he_aac`, `he_aac_v2` | AAC with the high half of its frequencies described (SBR), and with one channel described by the other as well (PS) |
| `h264_cropped` | 96 by 64, of which 92 by 58 are shown, two pixels in from the left |
| `h264_narrow` | 16 by 144, of which 6 by 130 are shown: less than a block across, which macOS's own decoder doesn't crop to |
| `h264_colors` | The full range, and primaries, transfer and matrix that differ from each other |
| `h264_interlaced` | The even and the odd rows coded apart where that is shorter (MBAFF), each picture in two slices, and CAVLC in place of the others' CABAC |
| `h264_grays` | 640 by 360, which some GPUs' decoders take: each picture is of one gray (Y is 30, 38 and so on), and comes with its own packet. Tests of other crates play it too |
| `h264_large` | Large enough for GPUs' decoders, and with what they are given: 636 by 362 are shown of 640 by 368, two pixels in and four down; each picture is of four slices, and made from up to four others, before and after it; the tenth packet is a key that three pictures after it still go back past |
| `h264_full_range` | Large enough for GPUs' decoders too, but of another size than those: 502 by 374 are shown of 512 by 384, four pixels in and two down, each wider than it is high; black is 0 and white 255 |
| `vp9_hidden` | 640 by 360: four of its packets have two pictures that aren't shown besides the one that is, and eight only show one that an earlier packet had; the packet in the middle has a key |
| `vp9_full_range` | 501 by 363, both odd; black is 0 and white 255, and the colors are BT.601's; two of its packets have a picture that isn't shown |
| `h264_10bit`, `vp9_444` | What the crate says it doesn't support |

The first four, all made by us from generated pictures and tones, are the
FFmpeg fork's (`machopo/make_samples.py` in github.com/machopo/grempreg, whose
CI decodes them with each build). `make.py` made the others the same way:

```sh
python3 crates/media_ffmpeg/tests/samples/make.py h264_grays
```

It needs an `ffmpeg` with libx264 and libvpx-vp9, and macOS for `he_aac` and
`he_aac_v2` (its `afconvert` encodes them). Encoders of another version write
other bytes, so run it to add a clip, not to check these.
