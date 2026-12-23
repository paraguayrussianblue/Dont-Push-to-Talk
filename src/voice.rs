//! 소리가 사람 목소리인지 판단한다. 소음 제거용 신경망(RNNoise)의 음성 확률만 가져다 쓴다.

use nnnoiseless::DenoiseState;

/// 모델은 48kHz 소리를 10ms씩만 받는다.
const MODEL_RATE: f32 = 48_000.0;
const FRAME: usize = DenoiseState::FRAME_SIZE;

pub struct VoiceDetector {
    model: Box<DenoiseState<'static>>,
    frame: [f32; FRAME],
    filled: usize,
    /// 모델이 함께 만드는 소음 제거 결과. 쓰지는 않는다.
    denoised: [f32; FRAME],
    probability: f32,
    /// 마이크 샘플레이트를 48kHz로 바꿀 때의 간격과 다음 위치.
    step: f32,
    position: f32,
    previous: f32,
}

impl VoiceDetector {
    pub fn new(sample_rate: f32) -> Self {
        let mut detector = Self {
            model: DenoiseState::new(),
            frame: [0.0; FRAME],
            filled: 0,
            denoised: [0.0; FRAME],
            probability: 0.0,
            step: sample_rate / MODEL_RATE,
            position: 0.0,
            previous: 0.0,
        };
        // 처음 한 번만 하는 준비 작업을 실시간 스레드에 떠넘기지 않는다.
        detector.run_model();
        detector
    }

    /// 가장 최근 10ms가 사람 목소리일 확률(0~1).
    pub fn probability(&self) -> f32 {
        self.probability
    }

    /// 듣지 않는 동안 예전 판단이 남지 않게 한다.
    pub fn forget(&mut self) {
        self.probability = 0.0;
    }

    pub fn push(&mut self, sample: f32) {
        // 비정상 값이 한 번이라도 들어가면 모델 상태가 영영 오염된다.
        let sample = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        while self.position < 1.0 {
            let value = self.previous + (sample - self.previous) * self.position;
            // 모델은 16비트 정수 범위의 값을 기대한다.
            self.frame[self.filled] = value * f32::from(i16::MAX);
            self.filled += 1;
            if self.filled == FRAME {
                self.run_model();
            }
            self.position += self.step;
        }
        self.position -= 1.0;
        self.previous = sample;
    }

    fn run_model(&mut self) {
        self.probability = self.model.process_frame(&mut self.denoised, &self.frame);
        self.filled = 0;
    }
}
