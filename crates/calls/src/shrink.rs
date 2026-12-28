//! Уменьшает кадр для маленькой версии стрима. Где экран снимает библиотека, она справляется сама, а
//! в Windows кадры отдаём ей мы, и размер она уже не меняет.

use crate::{SMALL_HEIGHT, VideoFrame};

const WIDTH: u32 = 848;
/// Кодировщики любят стороны, кратные этому.
const STEP: u32 = 16;

/// `None` — кадр и так не больше.
pub fn shrink(frame: &VideoFrame) -> Option<VideoFrame> {
    let (from, tall) = (frame.width, frame.height);
    if tall <= SMALL_HEIGHT && from <= WIDTH || from < 2 || tall < 2 {
        return None;
    }
    // Меньшая из двух сторон, чтобы картинка поместилась целиком.
    let (width, height) = if from * SMALL_HEIGHT > tall * WIDTH {
        (WIDTH, tall * WIDTH / from)
    } else {
        (from * SMALL_HEIGHT / tall, SMALL_HEIGHT)
    };
    let even = |side: u32| ((side + STEP / 2) / STEP).max(1) * STEP;
    let (width, height) = (even(width), even(height));
    let mut data = Vec::with_capacity((width * height * 3 / 2) as usize);
    let mut rest = &frame.data[..];
    let half = |side: u32| side.div_ceil(2);
    let colour = (half(from), half(tall), width / 2, height / 2);
    for (from, tall, width, height) in [(from, tall, width, height), colour, colour] {
        let (plane, next) = rest.split_at_checked((from * tall) as usize)?;
        plane_down(plane, (from as usize, tall as usize), (width, height), &mut data);
        rest = next;
    }
    Some(VideoFrame { width, height, data, source: frame.source, rotation: frame.rotation })
}

/// Каждая точка — среднее четырёх, взятых равномерно с её места на большом кадре.
fn plane_down(plane: &[u8], (from, tall): (usize, usize), size: (u32, u32), out: &mut Vec<u8>) {
    let spots = |many: usize, few: u32| {
        let few = few as usize;
        let spot = move |half: usize| (half * many / (few * 4)).min(many - 1);
        (0..few).map(move |one| (spot(one * 4 + 1), spot(one * 4 + 3))).collect::<Vec<_>>()
    };
    let columns = spots(from, size.0);
    let mut both = vec![0_u16; from];
    for (above, below) in spots(tall, size.1) {
        let (above, below) = (&plane[above * from..][..from], &plane[below * from..][..from]);
        // Строки складываем целиком: подряд процессор делает это сразу по многу точек.
        for ((sum, above), below) in both.iter_mut().zip(above).zip(below) {
            *sum = u16::from(*above) + u16::from(*below);
        }
        out.extend(
            columns.iter().map(|&(left, right)| (both[left] + both[right]).div_ceil(4) as u8),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capture, FrameSource};

    fn frame(width: u32, height: u32) -> VideoFrame {
        // Слева чёрное, справа белое, цвета у половин разные.
        let plane = |width: u32, height: u32, left: u8, right: u8| {
            (0..height).flat_map(move |_| {
                (0..width).map(move |x| if x * 2 < width { left } else { right })
            })
        };
        let (w, h) = (width.div_ceil(2), height.div_ceil(2));
        let data =
            plane(width, height, 16, 235).chain(plane(w, h, 90, 160)).chain(plane(w, h, 60, 200));
        let source = FrameSource::Own(Capture::Screen);
        VideoFrame { source, width, height, rotation: 0, data: data.collect() }
    }

    #[test]
    fn picture_stays_the_same_but_smaller() {
        for (size, wanted) in [
            ((1920, 1080), (848, 480)),
            ((1920, 1088), (848, 480)),
            ((2560, 1080), (848, 352)),
            ((1080, 1920), (272, 480)),
            ((1921, 1081), (848, 480)),
        ] {
            let small = shrink(&frame(size.0, size.1)).unwrap();
            assert_eq!((small.width, small.height), wanted, "{size:?}");
            let (width, height) = (wanted.0 as usize, wanted.1 as usize);
            assert_eq!(small.data.len(), width * height * 3 / 2);
            let row = &small.data[width * (height / 2)..][..width];
            assert_eq!((row[0], row[width - 1]), (16, 235));
            let colour = &small.data[width * height..][..width / 2];
            assert_eq!((colour[0], colour[width / 2 - 1]), (90, 160));
            assert_eq!(small.data[width * height * 5 / 4], 60);
        }
        assert!(shrink(&frame(640, 360)).is_none());
    }

    #[test]
    fn broken_frame_is_not_touched() {
        let short = VideoFrame { data: vec![0; 100], ..frame(1920, 1080) };
        assert!(shrink(&short).is_none());
    }
}
