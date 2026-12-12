"""Validate per-input monotonic timestamps against the ordinary desktop probe metrics."""

import math


def nonnegative_int(value):
    return type(value) is int and value >= 0


def deadline_ns(index, fps):
    # The same integer-microsecond capture clock is used for both adjacent deadlines.
    return (((index + 1) * 1_000_000 // fps) - (index * 1_000_000 // fps)) * 1000


def validate(trace, metrics, context):
    count = context["frame_count"]
    fps = context["target_pace_hz"]
    if not isinstance(trace, dict) or type(trace.get("version")) is not int or trace["version"] != 1:
        raise ValueError("unsupported frame timing trace")
    rows = trace.get("frames")
    if not isinstance(rows, list) or len(rows) != count:
        raise ValueError("frame trace must cover every source input")

    stages = {stage: [] for stage in ("encode", "transport", "decode", "scheduled_to_decode")}
    encoded = decoded = on_time = keys = codec_bytes = forward_bytes = service_ns = 0
    modes = []
    full_link = context.get("forward_link")

    for index, row in enumerate(rows):
        if not isinstance(row, dict):
            raise ValueError("invalid timing record")
        pts = row.get("source_pts_us")
        capture, encode, sent = (row.get(key) for key in ("capture_ns", "encode_start_ns", "encoded_ns"))
        if (not all(nonnegative_int(t) for t in (pts, capture, encode, sent))
                or pts != index * 1_000_000 // fps or not capture <= encode <= sent):
            raise ValueError("invalid source or encoder timestamp")
        stages["encode"].append(sent - encode)
        packet = row["delivery"]
        if packet is None:
            continue
        if not isinstance(packet, dict):
            raise ValueError("invalid delivery timing record")
        arrived, start, end = (packet.get(k) for k in ("arrived_ns", "decode_start_ns", "decoded_ns"))
        if (not all(nonnegative_int(t) for t in (arrived, start)) or not sent <= arrived <= start
                or (end is not None and (not nonnegative_int(end) or end < start))):
            raise ValueError("invalid receiver timestamp")
        payload, message = packet.get("codec_bytes"), packet.get("message_bytes")
        mode = packet.get("mode")
        if (not all(nonnegative_int(n) for n in (payload, message)) or not 0 < payload <= message
                or type(packet.get("key")) is not bool or mode not in ("H264", "Desktop", "MotionPatch", "SpatialKey")):
            raise ValueError("invalid delivery evidence")
        if not modes or modes[-1]["mode"] != mode:
            modes.append({"source_frame": index, "mode": mode})
        encoded += 1
        codec_bytes += payload
        keys += packet["key"]
        stages["transport"].append(arrived - sent)
        if end is not None:
            decoded += 1
            on_time += end <= deadline_ns(index, fps)
            stages["decode"].append(end - start)
            stages["scheduled_to_decode"].append(end)
        sample = packet["forward_link"]
        if full_link is None:
            if sample is not None:
                raise ValueError("unexpected per-frame link measurements")
        else:
            if not isinstance(sample, dict) or not all(nonnegative_int(sample.get(k)) for k in ("bytes", "service_ns")):
                raise ValueError("missing per-frame link measurements")
            forward_bytes += sample["bytes"]
            service_ns += sample["service_ns"]

    totals = {"encoded_frames": encoded, "received_frames": encoded, "decoded_frames": decoded,
              "on_time_frames": on_time, "keyframes": keys, "codec_bytes": codec_bytes}
    if any(metrics[k] != total for k, total in totals.items()) or modes != context["mode_changes"]:
        raise ValueError("frame timings disagree with aggregate counts, bytes or mode changes")
    if full_link is not None and (forward_bytes > full_link["forwarded_udp_bytes"]
                                  or service_ns > full_link["actual_service_ns"]):
        raise ValueError("per-frame intervals exceed whole-trial UDP counters")
    for stage, samples in stages.items():
        samples.sort()
        if not samples:
            raise ValueError("missing measured stage")
        for percentile in (50, 95, 99):
            rank = (percentile * len(samples) + 99) // 100 - 1
            measured_ms = samples[rank] / 1_000_000
            if not math.isclose(measured_ms, metrics[f"{stage}_p{percentile}"], abs_tol=0.000001):
                raise ValueError("per-frame timestamps disagree with aggregate percentiles")


def late_ranges(rows, fps):
    groups = []
    for index, row in enumerate(rows):
        packet = row["delivery"]
        end = packet["decoded_ns"] if packet is not None else None
        if end is None or end <= deadline_ns(index, fps):
            continue
        if groups and groups[-1][1] == index - 1:
            groups[-1][1] = index
        else:
            groups.append([index, index])
    return groups
