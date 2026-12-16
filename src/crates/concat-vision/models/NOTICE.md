# The compiled-in models

The downloaded models are listed in THIRD_PARTY_NOTICES.md at the
repository root and named in `src/models.rs`.

`selfie-segmentation.onnx` is Google's MediaPipe Selfie Segmentation model
(the general, 256 × 256 variant), converted to ONNX and published by the
ONNX Community at
<https://huggingface.co/onnx-community/mediapipe_selfie_segmentation>.
Both the model and the conversion are licensed under the Apache License,
Version 2.0; see THIRD_PARTY_NOTICES.md at the repository root.

The file is compiled into `concat-vision` with `include_bytes!`, so a
cutout needs no download and works the same on a desk and on a phone. The
model takes one RGB picture as `[1, 3, 256, 256]` floats in `0..=1` and
answers with `[1, 1, 256, 256]` probabilities that each pixel is a person.

`faces.onnx` is Google's MediaPipe BlazeFace (Full Range) face detector,
converted to ONNX by us from the file Google publishes at
<https://huggingface.co/litert-community/MediaPipe-FaceDetector-BlazeFace-Full-Range>
(`blaze_face_full_range.tflite`, SHA-256
`3698b18f063835bc609069ef052228fbe86d9c9a6dc8dcb7c7c2d69aed2b181b`). The
weights are unchanged, in half precision as published; the converted
network takes its picture as planes and answers the same numbers. Licensed
under the Apache License, Version 2.0. It is compiled in too, takes one RGB
picture as `[1, 3, 192, 192]` floats in `-1..=1`, and answers 2304 places
with a likelihood (`scores`) and a box and six points (`boxes`).
