//! Initial states for the packed engines. Large one-word liveness frontiers
//! can go straight to the device without an allocation per state.
use std::borrow::Cow;

use spock_engine::RawSeed;

use crate::{compact::compact_packed_program, layout::PackError, lower::PackedProgram};

pub(crate) enum Initial<'a> {
    Rows(Cow<'a, [Vec<u32>]>),
    Words(Vec<u32>),
}

impl Initial<'_> {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Rows(rows) => rows.len(),
            Self::Words(words) => words.len(),
        }
    }

    pub(crate) fn rows(&self) -> Result<&[Vec<u32>], String> {
        match self {
            Self::Rows(rows) => Ok(rows),
            Self::Words(_) => Err("single-word input requires a liveness plan".to_owned()),
        }
    }

    pub(crate) fn compact(&mut self, prog: &mut PackedProgram) -> u32 {
        match self {
            Self::Rows(rows) => compact_packed_program(prog, rows.to_mut()),
            // The liveness recorder stores whole words. A one-word state
            // cannot shrink further, even if some bits are constant.
            Self::Words(_) => 0,
        }
    }
}

pub(crate) fn pack(prog: &PackedProgram, raw: &RawSeed<'_>) -> Result<Initial<'static>, PackError> {
    let layout = &prog.layout;
    let maps = layout.direct_total_map_fields(raw);
    let n = raw.len();
    let workers = if n >= 4096 { raw.workers().clamp(1, 12) } else { 1 };
    if prog.liveness.is_some() && layout.words == 1 && n >= 4096 {
        let mut words = vec![0; n];
        let size = n.div_ceil(workers);
        let fill = |start, out: &mut [u32]| {
            for (i, word) in out.iter_mut().enumerate() {
                layout.pack_state_into(raw, start + i, &maps, std::slice::from_mut(word))?;
            }
            Ok::<_, PackError>(())
        };
        if workers == 1 {
            fill(0, &mut words)?;
        } else {
            std::thread::scope(|scope| {
                let threads: Vec<_> = words
                    .chunks_mut(size)
                    .enumerate()
                    .map(|(i, chunk)| scope.spawn(move || fill(i * size, chunk)))
                    .collect();
                for thread in threads {
                    thread.join().expect("pack worker")?;
                }
                Ok::<_, PackError>(())
            })?;
        }
        return Ok(Initial::Words(words));
    }

    let chunk = |start, end| {
        (start..end).map(|i| layout.pack_state_raw(raw, i, &maps)).collect::<Result<Vec<_>, _>>()
    };
    let rows = if workers == 1 {
        chunk(0, n)?
    } else {
        let size = n.div_ceil(workers);
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..n)
                .step_by(size)
                .map(|start| scope.spawn(move || chunk(start, (start + size).min(n))))
                .collect();
            let mut rows = Vec::with_capacity(n);
            for thread in threads {
                rows.append(&mut thread.join().expect("pack worker")?);
            }
            Ok::<_, PackError>(rows)
        })?
    };
    Ok(Initial::Rows(Cow::Owned(rows)))
}
