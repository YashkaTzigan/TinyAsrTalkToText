#!/usr/bin/env bash
# Только подготовка тестовых данных: ни приложение, ни тесты не запускают FFmpeg.
set -eu
out=$(cd "$(dirname "$0")" && pwd)
# Левый канал: тестовый тон 440 Гц; правый: тишина. После сведения амплитуда 0,25.
tone() { ffmpeg -nostdin -v error -y -f lavfi -i 'aevalsrc=0.5*sin(2*PI*440*t)|0:s=44100:d=0.4' "$@"; }
tone -c:a pcm_s16le "$out/tone.wav"
tone -c:a libmp3lame "$out/tone.mp3"
tone -c:a aac "$out/tone.aac"
tone -c:a aac "$out/tone.m4a"
tone -f lavfi -i 'color=s=16x16:d=0.4:r=10' -map 1:v -map 0:a -c:v mpeg4 -c:a aac "$out/video-aac.mp4"
tone -c:a libvorbis "$out/vorbis.ogg"
tone -c:a flac "$out/tone.flac"
tone -c:a libopus "$out/opus.ogg"
tone -c:a libopus "$out/opus.webm"
# Самостоятельный контейнер с видеодорожкой, но без звука.
ffmpeg -nostdin -v error -y -f lavfi -i 'color=s=16x16:d=0.1:r=10' -c:v mpeg4 "$out/video-only.mp4"
