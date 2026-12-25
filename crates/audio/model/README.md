# DeepFilterNet3

Нейросеть, которая отделяет голос от шума. Веса взяты без изменений из
[DeepFilterNet](https://github.com/Rikorose/DeepFilterNet) (`models/DeepFilterNet3_onnx.tar.gz`),
автор — Hendrik Schröter. Лицензия — MIT или Apache-2.0, здесь используется MIT:
[LICENSE-MIT](LICENSE-MIT).

Обработка звука вокруг сети — в `../src/deep_filter.rs`, она повторяет `libDF` из того же
проекта.

# Silero VAD

`speech.onnx` отличает речь от любых других звуков. Это файл `silero_vad_16k_op15.onnx` из
[silero-vad](https://github.com/snakers4/silero-vad) без изменений, автор — Silero Team, лицензия —
MIT: [LICENSE-SILERO](LICENSE-SILERO). Код вокруг — в `../src/speech.rs`.
