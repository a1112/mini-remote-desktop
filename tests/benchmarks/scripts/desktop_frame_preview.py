#!/usr/bin/env python3
"""Replay one reported input and export identical RGB crops with actual display timestamps."""
import argparse
import base64
import hashlib
import html
import json
from pathlib import Path
import struct
import subprocess
import sys
import zlib

import run_desktop_bandwidth as bench

WIDTH, HEIGHT = 256, 128


def load_ppm(path):
    header = f"P6\n{WIDTH} {HEIGHT}\n255\n".encode()
    blob = path.read_bytes()
    if not blob.startswith(header) or len(blob) != len(header) + WIDTH * HEIGHT * 3:
        raise ValueError(f"invalid RGB frame: {path.name}")
    return blob[len(header):]


def png(rgb):
    def chunk(kind, data):
        return struct.pack(">I",len(data)) + kind + data + struct.pack(">I",zlib.crc32(kind+data))
    rows = b"".join(b"\0"+rgb[y*WIDTH*3:(y+1)*WIDTH*3] for y in range(HEIGHT))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR",struct.pack(">IIBBBBB",WIDTH,HEIGHT,8,2,0,0,0))
            + chunk(b"IDAT",zlib.compress(rows,9)) + chunk(b"IEND",b""))


def read_capture(folder, scene, policy, index, capacity):
    info=json.loads((folder/"preview.json").read_text())
    pts=index*1_000_000//30
    if (info.get("source_pts_us"),info.get("frame"),info.get("scene"),info.get("policy"),
            info.get("link_kbps"),info.get("pixel_format"))!=(pts,index,scene,policy,capacity,"RGB8_BT601_limited"):
        raise ValueError("preview does not match the requested source frame and codec")
    x,y,w,h=info["roi"]
    if (w,h)!=(WIDTH,HEIGHT) or not (0<=x<=1920-w and 0<=y<=1080-h):
        raise ValueError("invalid preview rectangle")
    when=info["display_pts_us"]
    if when is not None and (type(when) is not int or when not in {i*1_000_000//30 for i in range(index+1)}):
        raise ValueError("invalid displayed timestamp")
    expected="waiting" if when is None else "fresh" if when==pts else "held"
    if info.get("status")!=expected or (folder/"display.ppm").exists() != (when is not None):
        raise ValueError("display evidence and timestamp disagree")
    source=load_ppm(folder/"source.ppm")
    decoded=load_ppm(folder/"display.ppm") if when is not None else None
    return info,source,decoded


def main():
    args=argparse.ArgumentParser(description=__doc__)
    args.add_argument("--report",type=Path,required=True)
    args.add_argument("--binary",type=Path,required=True)
    args.add_argument("--scene",choices=bench.SCENES,required=True)
    args.add_argument("--policies",nargs="+",choices=bench.POLICIES,required=True)
    args.add_argument("--frame",type=int,required=True)
    args.add_argument("--output",type=Path,required=True)
    opt=args.parse_args()
    r=json.loads(opt.report.read_text())
    bench.validate_report(r)
    meta=r["metadata"]
    settings=meta["options"]
    if (not 0<=opt.frame<bench.FRAMES or opt.scene not in settings["scenes"]
            or not set(opt.policies)<=set(settings["policies"]) or len(set(opt.policies))!=len(opt.policies)):
        args.error("choose a source frame and distinct measured policies from this report")
    binary=opt.binary.resolve()
    if bench.digest(binary)!=meta.get("binary_sha256"):
        args.error("executable digest differs from the measured release binary")
    opt.output.mkdir(parents=True,exist_ok=False)
    panels=[]
    snapshots=[]
    first=None
    roi=None
    capacity=settings.get("link_kbps")
    for policy in opt.policies:
        folder=opt.output/policy
        cmd=[str(binary),opt.scene,policy]
        if capacity is not None:
            cmd.append(str(capacity))
            if settings["reference_keys"]:
                cmd.append("reference-keys")
        cmd+=["--crop",str(opt.frame),str(folder.resolve())]
        with (opt.output/(policy+".log")).open("w") as log:
            subprocess.run(cmd,stdout=log,stderr=subprocess.STDOUT,timeout=90,check=True)
        info,src,decoded=read_capture(folder,opt.scene,policy,opt.frame,capacity)
        if first is None:
            first,roi=src,info["roi"]
            panels.append(("Source",src))
        if src!=first or roi!=info["roi"]:
            raise ValueError("policies used different source pixels or positions")
        stamp="waiting" if decoded is None else f"{info['status']} · {info['display_pts_us']/1_000_000:.3f} s"
        panels.append((f"{policy} · {stamp}",decoded))
        snapshots.append({**info,"source_rgb_sha256":hashlib.sha256(src).hexdigest(),
                          "display_rgb_sha256":hashlib.sha256(decoded).hexdigest() if decoded is not None else None})
    svg=[f'<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{24+536*len(panels)}" height="341">',
         '<rect width="100%" height="100%" fill="#f7f7f5"/>',
         f'<g font-family="Helvetica, sans-serif" fill="#17222b"><text x="20" y="29" font-size="21">'
         f'{html.escape(opt.scene)} · source frame {opt.frame} · {opt.frame/30:.3f} s</text>']
    for i,(label,pixels) in enumerate(panels):
        x=20+536*i
        svg.append(f'<text x="{x}" y="63" font-size="18">{html.escape(label)}</text>')
        if pixels is not None:
            data=base64.b64encode(png(pixels)).decode()
            svg.append(f'<image x="{x}" y="75" width="512" height="256" style="image-rendering:pixelated" xlink:href="data:image/png;base64,{data}"/>')
    svg.append('</g></svg>')
    (opt.output/"crops.svg").write_text("".join(svg))
    (opt.output/"evidence.json").write_text(json.dumps({"report_sha256":bench.digest(opt.report),"binary_sha256":meta["binary_sha256"],
            "commit":meta["commit"],"captures":snapshots},indent=2)+"\n")
    print(opt.output/"crops.svg")
    return 0

if __name__=="__main__":
    sys.exit(main())
