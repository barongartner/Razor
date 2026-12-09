#!/usr/bin/env bash
# Synthetic Auto Reframe test clips with known subject positions. Runs on the helper in a folder
# holding three of the team's raw photos (DSC_0210.jpg: player #1 from behind, DSC_0216.jpg:
# players kneeling in a row, DSC_0220.jpg: boards and ice).
#
#   player_pan.mp4  12 s, 1920x1080. Shot 1 (0 to 7 s): one player over the boards; his
#                   center x in pixels is CX below. Shot 2 (7 to 12 s): a pan across the team.
#   ball.mp4        6 s, nobody in frame, an orange ball at (960 + 600 sin 0.9t, 600 + 150 sin 1.7t).
set -euo pipefail
ffmpeg -v error -y -i DSC_0210.jpg -vf "crop=1300:1530:420:470,scale=-2:760" patch.png
ffmpeg -v error -y -i DSC_0220.jpg -vf "crop=1200:675:0:0,scale=1920:1080" bg.png
U1='((t-1.5)/2.5)'
U2='(t-5)'
CX="if(lt(t,1.5),400,if(lt(t,4),400+1100*$U1*$U1*(3-2*$U1),if(lt(t,5),1500,if(lt(t,6),1500-800*$U2*$U2*(3-2*$U2),700))))"
ffmpeg -v error -y -loop 1 -framerate 30 -t 7 -i bg.png -loop 1 -framerate 30 -t 7 -i patch.png \
  -loop 1 -framerate 30 -t 5 -i DSC_0216.jpg -filter_complex \
  "[0][1]overlay=x='$CX-w/2':y=H-h-40,format=yuv420p,setsar=1[a];[2]scale=3600:-2,crop=1920:1080:'200+300*t':1150,format=yuv420p,setsar=1[b];[a][b]concat=n=2:v=1:a=0[v]" \
  -map "[v]" -c:v libx264 -preset veryfast -crf 20 -r 30 player_pan.mp4
ffmpeg -v error -y -loop 1 -framerate 30 -t 6 -i bg.png \
  -f lavfi -i "color=c=0xff6a00:s=80x80:r=30,format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='if(lt(hypot(X-40,Y-40),38),255,0)'" \
  -filter_complex "[0][1]overlay=x='960+600*sin(0.9*t)-40':y='600+150*sin(1.7*t)-40':shortest=1,format=yuv420p,setsar=1[v]" \
  -map "[v]" -t 6 -c:v libx264 -preset veryfast -crf 20 -r 30 ball.mp4
ls -la ./*.mp4
