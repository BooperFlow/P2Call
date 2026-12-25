# Эти классы вызываются из Rust через JNI, по имени.
-keep class app.p2call.CallBridge { *; }
-keep class app.p2call.AudioBridge { *; }
-keep class app.p2call.Notifier { *; }
-keep class app.p2call.Files { *; }
