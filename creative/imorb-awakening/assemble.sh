#!/usr/bin/env bash
# Assemble approved, conformed footage. This is not an AI video generator.
set -euo pipefail
if (( $# < 2 || $# > 3 )); then
  echo "Usage: bash assemble.sh CLIP_DIR OUTPUT_DIR [MIX_WAV]" >&2
  exit 2
fi
for tool in ffmpeg ffprobe jq; do command -v "$tool" >/dev/null; done
here=$(dirname "$(realpath "$0")")
input=$(realpath "$1")
mkdir -p "$2"
output=$(realpath "$2")
font=/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf
[[ -f "$font" ]] || { echo "Install DejaVu Sans Bold or adapt the documented font path." >&2; exit 1; }
master="$output/imorb-awakening-master.mov"
delivery="$output/imorb-awakening-delivery.mp4"
[[ ! -e "$master" && ! -e "$delivery" ]] || { echo "Output exists; use a new output directory." >&2; exit 1; }

inputs=()
filters=""
labels=""
i=0
total=0
while IFS=, read -r shot scene start end frames start_tc end_tc seconds clip; do
  [[ "$shot" == shot ]] && continue
  [[ "$start" -eq "$total" && "$end" -eq $((start + frames)) && "$frames" -eq $((seconds * 24)) ]]
  file="$input/$clip"
  probe=$(ffprobe -v error -count_frames -select_streams v:0 -show_streams -of json "$file")
  if ! jq -e --arg frames "$frames" --arg seconds "$seconds" '
    .streams[0] | .width == 1920 and .height == 1080 and
    .r_frame_rate == "24/1" and .avg_frame_rate == "24/1" and
    .sample_aspect_ratio == "1:1" and .nb_read_frames == $frames and
    .color_space == "bt709" and .color_transfer == "bt709" and .color_primaries == "bt709" and
    (((.duration | tonumber) - ($seconds | tonumber)) | fabs) < 0.001
  ' <<<"$probe" >/dev/null; then
    echo "$clip must be 1920x1080, 24 CFR, square pixels, Rec.709, $frames frames / $seconds seconds." >&2
    exit 1
  fi
  inputs+=(-i "$file")
  filters+="[$i:v:0]setpts=PTS-STARTPTS[v$i];"
  labels+="[v$i]"
  total=$end
  i=$((i + 1))
done < "$here/edit-timeline.csv"
[[ "$i" -eq 5 && "$total" -eq 600 ]] || { echo "Expected five shots totaling 600 frames." >&2; exit 1; }

audio_map=(-an)
delivery_audio=(-an)
if (( $# == 3 )); then
  mix=$(realpath "$3")
  probe=$(ffprobe -v error -select_streams a:0 -show_streams -of json "$mix")
  jq -e '.streams[0] | (.codec_name | startswith("pcm_")) and
    .sample_rate == "48000" and .channels == 2 and
    (((.duration | tonumber) - 25) | fabs) < 0.001' <<<"$probe" >/dev/null || {
      echo "Mix must be 25 seconds of stereo 48kHz PCM; master loudness separately." >&2; exit 1;
    }
  inputs+=(-i "$mix")
  audio_map=(-map 5:a:0 -c:a pcm_s24le)
  delivery_audio=(-map 0:a:0 -c:a aac -b:a 320k)
else
  echo "SILENT PREVIEW: no audio supplied; not release-ready." >&2
fi

# Frame-indexed alpha: no text through f528; full f534–594; zero again f599.
alpha="if(lt(n,528),0,if(lt(n,534),(n-528)/6,if(lt(n,594),1,(599-n)/5)))"
filters+="${labels}concat=n=5:v=1:a=0,drawtext=fontfile=$font:text='SOFTWARE HAS':fontsize=64:fontcolor=0xF2F4F1:x=(w-text_w)/2:y=118:alpha='$alpha',drawtext=fontfile=$font:text='WORKERS NOW.':fontsize=64:fontcolor=0xF2F4F1:x=(w-text_w)/2:y=198:alpha='$alpha'[out]"
ffmpeg -hide_banner -loglevel warning -n -filter_complex_threads 1 "${inputs[@]}" \
  -filter_complex "$filters" -map '[out]' "${audio_map[@]}" -t 25 \
  -c:v prores_ks -profile:v 3 -pix_fmt yuv422p10le -threads 2 \
  -color_primaries bt709 -color_trc bt709 -colorspace bt709 "$master"
ffmpeg -hide_banner -loglevel warning -n -i "$master" -map 0:v:0 "${delivery_audio[@]}" \
  -c:v libx264 -preset medium -crf 18 -pix_fmt yuv420p -threads 2 \
  -color_primaries bt709 -color_trc bt709 -colorspace bt709 -movflags +faststart "$delivery"
probe=$(ffprobe -v error -count_frames -select_streams v:0 -show_streams -of json "$delivery")
jq -e '.streams[0] | .nb_read_frames == "600" and .avg_frame_rate == "24/1" and .duration == "25.000000"' <<<"$probe" >/dev/null
echo "PASS: 600 frames, 24 fps, 25.000 s. Master and delivery written to $output"
