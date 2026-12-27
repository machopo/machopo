//! Decodes the renderers' videos of H.264 on the GPU through Media Foundation, on a
//! Direct3D 11 device of its own: each picture is a texture that Viz's device has, too,
//! which it draws as it is. What a page wrote is taken apart by the system; here only
//! what is needed to ask for that is read of it ([`H264Stream`]). (Chromium's
//! `media::D3D11VideoDecoder`, which takes it apart by itself.)

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use gfx::Size;
use media_base::h264::{ParameterSets, Sps, UnitKind, length_bytes, to_annex_b, units};
use media_base::{ComingPictures, H264Rules, H264Step, H264Stream};
use media_platform::{D3d11Device, D3d11H264Decoder, UnfinishedPicture as SystemsPicture};
use protocol::video_decoder::DecodedBy;
use protocol::viz::MAX_VIDEO_PIXELS;
use viz_platform::windows::{d3d12_device, nv12_texture};

use crate::decoded_pictures::{DecodedPlanes, DecodingDevice};
use crate::h264_stream::{self, info_of};
use crate::video_decoders::{CantDecode, Decoded, PictureDecoder, UnfinishedPicture};

/// How many of these there may be at once: more were never tried, and a driver that has
/// too much to decode may take the whole computer's GPU with it. A page seldom has as many;
/// the renderer decodes the others.
pub(crate) const MOST_AT_ONCE: usize = 8;

/// How many pixels a texture may have that a picture is decoded to: a driver may have
/// more than the picture.
const MOST_PIXELS: u32 = MAX_VIDEO_PIXELS.saturating_mul(2);

/// One for a track whose file has `extra_data`, that decodes on `system`, for pictures
/// that are left on `device`.
pub(crate) fn create(
    system: &Arc<D3d11Device>,
    device: DecodingDevice,
    extra_data: &[u8],
) -> Result<Box<dyn PictureDecoder>, CantDecode> {
    let (system, drawn_with) = (Arc::clone(system), d3d12_device(device.device())?);
    let make = move |Size { width, height }| {
        let size = (width, height);
        let made = D3d11H264Decoder::new(&system, &drawn_with, size, MOST_PIXELS);
        made.map_err(CantDecode::from)
    };
    let pictures = Pictures::new(extra_data, make)?;
    Ok(Box::new(Decoder { pictures, device }))
}

/// What the system is given.
struct Rules;

impl H264Rules for Rules {
    fn check(&self, sps: &Sps) -> Result<(), &'static str> {
        h264_stream::Rules(DecodedBy::Hardware).check(sps)
    }

    /// All that is coded is wanted of it, wherever the picture is in that.
    fn is_uncropped(&self, _: &Sps) -> bool {
        true
    }

    /// It would let its textures go for others as it comes to another set, with the driver
    /// still at them for all that is known.
    fn takes_other_sets(&self) -> bool {
        false
    }
}

/// What decodes pictures of one size, and knows each by a number: the system's, or what
/// stands in for it in tests.
trait NumbersPictures {
    type Picture: Numbered;

    fn send(&mut self, packet: &[u8], number: i64) -> Result<(), CantDecode>;
    fn receive(&mut self) -> Result<Option<Self::Picture>, CantDecode>;
    fn finish(&mut self) -> Result<(), CantDecode>;
}

trait Numbered {
    fn number(&self) -> i64;
    /// Of all that is coded.
    fn size(&self) -> Size;
}

impl NumbersPictures for D3d11H264Decoder {
    type Picture = SystemsPicture;

    fn send(&mut self, packet: &[u8], number: i64) -> Result<(), CantDecode> {
        Ok(self.send(packet, number)?)
    }

    fn receive(&mut self) -> Result<Option<SystemsPicture>, CantDecode> {
        Ok(self.receive()?)
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        Ok(self.finish()?)
    }
}

impl Numbered for SystemsPicture {
    fn number(&self) -> i64 {
        self.time()
    }

    fn size(&self) -> Size {
        Size::new(self.width(), self.height())
    }
}

/// What is known of a packet's picture before it comes.
struct Coming {
    /// None if it isn't shown.
    time: Option<Duration>,
    sps: Sps,
}

/// The pictures of a stream: what a decoder gives, and then another in its place as the
/// stream goes on as something else.
struct Pictures<D: NumbersPictures> {
    stream: H264Stream<Rules>,
    length_bytes: usize,
    make: Box<dyn Fn(Size) -> Result<D, CantDecode>>,
    /// None before the first packet.
    decoder: Option<D>,
    coming: ComingPictures<Coming>,
    /// What the one before had left.
    left: VecDeque<(D::Picture, Coming)>,
}

impl<D: NumbersPictures> Pictures<D> {
    fn new(
        extra_data: &[u8],
        make: impl Fn(Size) -> Result<D, CantDecode> + 'static,
    ) -> Result<Self, CantDecode> {
        Ok(Self {
            stream: H264Stream::new(extra_data, Rules)?,
            length_bytes: length_bytes(extra_data),
            make: Box::new(make),
            decoder: None,
            coming: ComingPictures::default(),
            left: VecDeque::new(),
        })
    }

    fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        let H264Step::Decode {
            sps,
            record,
            packet,
        } = self.stream.next(packet, time)?
        else {
            return Ok(());
        };
        // The system says nothing of one.
        let mut its_units = units(&packet, self.length_bytes);
        if !its_units.any(|unit| UnitKind::of(unit) == UnitKind::Slice) {
            return Err("a packet without a picture".into());
        }
        let mut stream = Vec::new();
        if let Some(record) = record {
            // One after the other: it is gone, with all that it has on the GPU, before there
            // is another.
            if let Some(mut before) = self.decoder.take() {
                before.finish()?;
                while let Some(picture) = next_picture(&mut before, &mut self.coming)? {
                    self.left.push_back(picture);
                }
            }
            self.coming.clear();
            let sets = ParameterSets::of_record(&record);
            stream = sets.ok_or("sets that can't be read")?.to_annex_b();
            self.decoder = Some((self.make)(sps.coded_size)?);
        }
        stream.extend(to_annex_b(&packet, self.length_bytes));
        let decoder = self.decoder.as_mut().ok_or("nothing to decode by")?;
        let number = self.coming.push(Coming { time, sps });
        decoder.send(&stream, number)
    }

    fn receive(&mut self) -> Result<Option<(D::Picture, Coming)>, CantDecode> {
        if let Some(picture) = self.left.pop_front() {
            return Ok(Some(picture));
        }
        match &mut self.decoder {
            Some(decoder) => next_picture(decoder, &mut self.coming),
            None => Ok(None),
        }
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        self.decoder.as_mut().map_or(Ok(()), D::finish)
    }
}

/// The next of `decoder`'s, with what is known of it.
fn next_picture<D: NumbersPictures>(
    decoder: &mut D,
    coming: &mut ComingPictures<Coming>,
) -> Result<Option<(D::Picture, Coming)>, CantDecode> {
    while let Some(picture) = decoder.receive()? {
        let Some(its) = coming.take(picture.number()) else {
            continue;
        };
        if picture.size() != its.sps.coded_size {
            return Err("a picture of another size than the stream says".into());
        }
        return Ok(Some((picture, its)));
    }
    Ok(None)
}

struct Decoder {
    pictures: Pictures<D3d11H264Decoder>,
    device: DecodingDevice,
}

impl PictureDecoder for Decoder {
    fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        self.pictures.send(packet, time)
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        self.pictures.finish()
    }

    fn receive(&mut self) -> Result<Option<Box<dyn UnfinishedPicture>>, CantDecode> {
        let next = self.pictures.receive()?;
        Ok(next.map(|(picture, coming)| {
            Box::new(Unfinished {
                picture,
                coming,
                device: self.device.clone(),
            }) as _
        }))
    }
}

struct Unfinished {
    picture: SystemsPicture,
    coming: Coming,
    device: DecodingDevice,
}

impl UnfinishedPicture for Unfinished {
    fn wait(self: Box<Self>) -> Result<Decoded, CantDecode> {
        let Self {
            picture,
            coming: Coming { time, sps },
            device,
        } = *self;
        let picture = picture.wait()?;
        let texture = nv12_texture(device.device(), picture.texture())?;
        let planes = DecodedPlanes::Together(&texture);
        let picture = device
            .picture(planes, sps.visible_rect, picture)
            .ok_or("a picture that Viz doesn't draw")?;
        Ok(Decoded {
            picture,
            time,
            info: info_of(&sps),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::test_decoder::{Track, full_range, grays, moving};

    /// What became of the decoders, each by its number.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Did {
        Made(usize, Size),
        /// The packet of that number, and whether it starts with sets of parameters.
        Sent(usize, i64, bool),
        Finished(usize),
        Gone(usize),
    }

    type Log = Rc<RefCell<Vec<Did>>>;

    /// Gives the pictures in the order that they come in, the last one always late.
    struct Fake {
        at: usize,
        size: Size,
        log: Log,
        inside: VecDeque<i64>,
        is_finished: bool,
        sets: Vec<Vec<u8>>,
    }

    struct Picture {
        number: i64,
        size: Size,
    }

    impl Numbered for Picture {
        fn number(&self) -> i64 {
            self.number
        }

        fn size(&self) -> Size {
            self.size
        }
    }

    impl NumbersPictures for Fake {
        type Picture = Picture;

        fn send(&mut self, packet: &[u8], number: i64) -> Result<(), CantDecode> {
            let has_sets = packet.starts_with(&[0, 0, 0, 1, 0x67]);
            self.log
                .borrow_mut()
                .push(Did::Sent(self.at, number, has_sets));
            if has_sets {
                self.sets.push(packet.to_vec());
            }
            self.inside.push_back(number);
            Ok(())
        }

        fn receive(&mut self) -> Result<Option<Picture>, CantDecode> {
            let late = usize::from(!self.is_finished);
            let next = (self.inside.len() > late).then(|| self.inside.pop_front());
            Ok(next.flatten().map(|number| Picture {
                number,
                size: self.size,
            }))
        }

        fn finish(&mut self) -> Result<(), CantDecode> {
            self.log.borrow_mut().push(Did::Finished(self.at));
            self.is_finished = true;
            Ok(())
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.log.borrow_mut().push(Did::Gone(self.at));
        }
    }

    fn pictures(track: &Track) -> (Pictures<Fake>, Log) {
        let log = Log::default();
        let its = Rc::clone(&log);
        let make = move |size| {
            let made = |did: &&Did| matches!(did, Did::Made(..));
            let at = its.borrow().iter().filter(made).count();
            its.borrow_mut().push(Did::Made(at, size));
            Ok(Fake {
                at,
                size,
                log: Rc::clone(&its),
                inside: VecDeque::new(),
                is_finished: false,
                sets: Vec::new(),
            })
        };
        (Pictures::new(track.extra_data, make).unwrap(), log)
    }

    fn at(at: usize) -> Option<Duration> {
        Some(Duration::from_millis(at as u64))
    }

    /// The times of those there are, and where in what is coded each is.
    fn there_are(pictures: &mut Pictures<Fake>) -> Vec<(Option<Duration>, gfx::Rect)> {
        std::iter::from_fn(|| pictures.receive().unwrap())
            .map(|(_, Coming { time, sps })| (time, sps.visible_rect))
            .collect()
    }

    /// All that the one before had left comes first, with what was known of it, and that
    /// one is gone before another is made.
    #[test]
    fn another_takes_its_place_as_the_stream_goes_on_as_another() {
        let tracks = [moving(), full_range()];
        let [first, second] = tracks.each_ref().map(|track| {
            let sets = ParameterSets::of_record(track.extra_data).unwrap();
            Sps::read(sets.sps[0]).unwrap()
        });
        let joined = Track::joined(&tracks);
        let (mut pictures, log) = pictures(&joined);
        let midway = tracks[0].packets.len();
        for time in [0, 1] {
            pictures.send(joined.packets[time], at(time)).unwrap();
            let before = time.checked_sub(1).map(at);
            let before = before.map(|time| (time, first.visible_rect));
            assert_eq!(there_are(&mut pictures), Vec::from_iter(before));
        }
        pictures.send(joined.packets[midway], at(2)).unwrap();
        assert_eq!(there_are(&mut pictures), [(at(1), first.visible_rect)]);
        pictures.finish().unwrap();
        assert_eq!(there_are(&mut pictures), [(at(2), second.visible_rect)]);
        drop(pictures);
        let expected = [
            Did::Made(0, Size::new(640, 368)),
            Did::Sent(0, 0, true),
            Did::Sent(0, 1, false),
            Did::Finished(0),
            Did::Gone(0),
            Did::Made(1, Size::new(512, 384)),
            Did::Sent(1, 2, true),
            Did::Finished(1),
            Did::Gone(1),
        ];
        assert_eq!(*log.borrow(), expected);
    }

    /// Though its pictures are as large, and one of the same set goes on.
    #[test]
    fn one_decoder_has_one_set_of_parameters() {
        let joined = Track::joined(&[moving(), moving(), grays()]);
        let (mut pictures, log) = pictures(&joined);
        for (time, packet) in joined.packets.iter().enumerate() {
            pictures.send(packet, at(time)).unwrap();
            there_are(&mut pictures);
        }
        let made = log.borrow().iter().copied().collect::<Vec<_>>();
        let made = made.iter().filter(|did| matches!(did, Did::Made(..)));
        let size = Size::new(640, 368);
        assert!(made.eq(&[Did::Made(0, size), Did::Made(1, size)]));
    }

    /// It has nothing to go by as to where the picture is in what it decodes.
    #[test]
    fn the_system_hears_nothing_of_what_is_cropped() {
        let track = moving();
        let sets = ParameterSets::of_record(track.extra_data).unwrap();
        let (mut pictures, _) = pictures(&track);
        pictures.send(track.packets[0], at(0)).unwrap();
        let expected = ParameterSets {
            sps: vec![&*Sps::uncropped(sets.sps[0]).unwrap().leak()],
            pps: sets.pps.clone(),
        }
        .to_annex_b();
        let decoder = pictures.decoder.as_ref().unwrap();
        assert!(decoder.sets[0].starts_with(&expected));
        assert_ne!(expected, sets.to_annex_b());
    }

    /// The client then goes on by itself, which knows what becomes of such.
    #[test]
    fn a_packet_without_a_picture_is_an_error() {
        let track = moving();
        let (mut pictures, log) = pictures(&track);
        // Filler, in a unit of two bytes.
        let error = pictures.send(&[0, 0, 0, 2, 0x0c, 0x80], at(0)).unwrap_err();
        assert_eq!(error.to_string(), "a packet without a picture");
        assert_eq!(*log.borrow(), []);
        assert!(pictures.receive().unwrap().is_none());
        pictures.finish().unwrap();
    }

    /// One of no packet isn't shown, and one that isn't as the stream says is an error.
    #[test]
    fn a_picture_is_what_its_packet_says() {
        let track = moving();
        let (mut pictures, _) = pictures(&track);
        for time in [0, 1] {
            pictures.send(track.packets[time], at(time)).unwrap();
        }
        pictures.decoder.as_mut().unwrap().inside.push_front(7);
        let times = there_are(&mut pictures).into_iter().map(|(time, _)| time);
        assert_eq!(times.collect::<Vec<_>>(), [at(0)]);
        pictures.decoder.as_mut().unwrap().size.height += 16;
        pictures.finish().unwrap();
        assert!(pictures.receive().is_err());
    }
}
