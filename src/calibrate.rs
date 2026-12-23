//! 주변 소음과 목소리를 차례로 들어 보고 알맞은 감도를 계산한다.

/// 목소리가 소음보다 이만큼도 크지 않으면 어떤 기준을 잡아도 오작동이 잦다.
const MIN_COMFORTABLE_GAP_DB: f32 = 10.0;

/// 기준을 목소리보다 이보다 더 낮게 잡아도 반응은 거의 빨라지지 않는다.
/// 소음 제거 마이크처럼 평소에 완전히 무음이면 소음만 보고는 기준이 끝없이 내려간다.
const MAX_BELOW_VOICE_DB: f32 = 30.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recommendation {
    pub threshold_db: f32,
    pub noise_db: f32,
    pub voice_db: f32,
    pub noisy: bool,
}

/// 측정값이 없거나 목소리가 소음과 구분되지 않으면 `None`.
pub fn recommend(noise: &[f32], voice: &[f32], voice_only: bool) -> Option<Recommendation> {
    // 소음은 거의 가장 큰 순간(키보드 소리 등)을 본다.
    let strict = recommend_above(percentile(noise, 0.95)?, voice);
    if voice_only && strict.is_none_or(|r| r.noisy) {
        // 키보드가 목소리만큼 크면 음량으로는 못 가른다. 그건 음성 감지에 맡기고 평소 소음만 넘긴다.
        return recommend_above(percentile(noise, 0.5)?, voice).or(strict);
    }
    strict
}

fn recommend_above(noise_db: f32, voice: &[f32]) -> Option<Recommendation> {
    let speaking: Vec<f32> = voice
        .iter()
        .copied()
        .filter(|&v| v > noise_db + 3.0)
        .collect();
    if speaking.len() * 10 < voice.len() {
        return None;
    }
    // 목소리는 말하는 동안의 보통 크기를 본다.
    let voice_db = percentile(&speaking, 0.5)?;
    let gap = voice_db - noise_db;
    // 기준이 낮을수록 말의 첫소리를 빨리 잡으므로 소음 쪽에 가깝게 둔다.
    let threshold_db = (noise_db + (gap * 0.4).min(12.0)).max(voice_db - MAX_BELOW_VOICE_DB);
    Some(Recommendation {
        threshold_db: threshold_db.round(),
        noise_db,
        voice_db,
        noisy: gap < MIN_COMFORTABLE_GAP_DB,
    })
}

fn percentile(values: &[f32], p: f32) -> Option<f32> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    let index = (sorted.len().checked_sub(1)? as f32 * p).round() as usize;
    sorted.get(index).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_room() {
        let r = recommend(&[-65.0; 90], &[-30.0; 90], false).unwrap();
        assert_eq!(r.threshold_db, -53.0);
        assert!(!r.noisy);
    }

    #[test]
    fn noise_cancelling_mic_with_digital_silence() {
        assert_eq!(
            recommend(&[-100.0; 90], &[-25.0; 90], false)
                .unwrap()
                .threshold_db,
            -55.0
        );
    }

    #[test]
    fn pauses_between_words_do_not_lower_the_voice_level() {
        let mut voice = vec![-65.0; 60];
        voice.extend([-30.0; 30]);
        assert_eq!(
            recommend(&[-65.0; 90], &voice, false).unwrap().voice_db,
            -30.0
        );
    }

    #[test]
    fn one_off_bang_during_noise_is_ignored() {
        let mut noise = vec![-60.0; 98];
        noise.extend([-10.0; 2]);
        assert_eq!(
            recommend(&noise, &[-30.0; 90], false).unwrap().noise_db,
            -60.0
        );
    }

    #[test]
    fn warns_when_voice_is_close_to_noise() {
        let r = recommend(&[-40.0; 90], &[-33.0; 90], false).unwrap();
        assert!(r.noisy);
        assert!(r.threshold_db > -40.0 && r.threshold_db < -33.0);
    }

    #[test]
    fn typing_as_loud_as_voice_is_left_to_the_voice_filter() {
        let mut noise = vec![-65.0; 60];
        noise.extend([-30.0; 30]);
        assert_eq!(recommend(&noise, &[-30.0; 90], false), None);
        let r = recommend(&noise, &[-30.0; 90], true).unwrap();
        assert_eq!(r.threshold_db, -53.0);
        assert!(!r.noisy);
    }

    #[test]
    fn fails_without_voice_or_samples() {
        assert_eq!(recommend(&[-60.0; 90], &[-60.0; 90], false), None);
        assert_eq!(recommend(&[], &[-30.0; 90], false), None);
        assert_eq!(recommend(&[-60.0; 90], &[], false), None);
    }
}
