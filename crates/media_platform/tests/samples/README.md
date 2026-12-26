# The sounds `media_platform`'s tests decode

`channels_<N>.packets` is AAC whose channels are arranged as the format's number
`<N>` has them, each with a tone of its own; `channels_6_sbr.packets` is the same
with the upper half of its frequencies described (SBR). Each is eight packets from
the middle of the sound: a packet's length (a little-endian `u32`), then its bytes.

`starts.packets` is one channel at 32,000 Hz, six packets around where its tone
starts: such a packet has much that is only heard with the one after it.

All of them are made by `make.py` from generated tones, which needs an `ffmpeg` and
macOS's `afconvert`. Encoders of another version write other bytes, so run it to add
a sound, not to check these:

```sh
python3 crates/media_platform/tests/samples/make.py
```
