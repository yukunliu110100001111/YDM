"""Render a local YDM network snapshot without JavaScript or external resources."""
from html import escape
import math
from statistics import median


_STYLE = """
*{box-sizing:border-box}
:root{color-scheme:light;--text:#142944;--quiet:#53657c;--edge:#dde5ef;--surface:#fff;--back:#f2f6fa;
 --positive:#00745b;--negative:#b62f34;--blue:#1262c0}
body{margin:0;color:var(--text);background:var(--back);font:14px/1.5 -apple-system,BlinkMacSystemFont,
 "Segoe UI","Microsoft YaHei",sans-serif;font-variant-numeric:tabular-nums}
main{width:min(1190px,94%);margin:30px auto;overflow-wrap:anywhere}
header,.heading,.key{display:flex;align-items:center;gap:12px;flex-wrap:wrap}
h1,h2,p{margin:0}h1{font-size:23px;letter-spacing:-.4px}h2{font-size:16px}
.logo{background:#1168ce;color:#fff;padding:6px 10px;border-radius:8px;font-weight:750}
.state{margin-left:auto;font-weight:650;color:var(--blue)}
small,.meta,p,th{color:var(--quiet);font-size:13px;font-weight:400}
.meta{margin-top:8px}p{margin-top:12px;overflow-wrap:anywhere}
section,article{background:var(--surface);border:1px solid var(--edge);border-radius:14px;padding:20px;min-width:0}
section,.panels{margin-top:16px}
.metrics{display:grid;grid-template-columns:repeat(4,1fr);padding:16px 0}
.metrics div{padding:0 20px;overflow-wrap:anywhere}
.metrics div+div{border-left:1px solid var(--edge)}
b{font-size:28px;display:block;letter-spacing:-.6px}
.good{color:var(--positive)}.bad{color:var(--negative)}
.panels{display:grid;grid-template-columns:1.28fr 1fr;gap:16px}
.heading{justify-content:space-between;margin-bottom:12px}
.key{color:var(--quiet);font-size:13px}
i{display:inline-block;width:10px;height:10px;border-radius:3px;margin-right:6px;background:var(--color)}
svg{width:100%;display:block;margin:10px 0}
text{fill:var(--quiet);font-size:14px}
.scroll{overflow:auto}
table{width:100%;border-collapse:collapse;font-size:14px}
th,td{text-align:right;white-space:nowrap;padding:10px 8px;border-bottom:1px solid var(--edge)}
th:first-child,td:first-child{text-align:left;padding-left:0}
th:last-child,td:last-child{padding-right:0}
tr:last-child td{border-bottom:0}
.bar{display:flex;overflow:hidden;border-radius:6px;background:var(--back);height:10px;margin:6px 0 14px}
.bar span{background:var(--color)}
.empty{display:grid;place-items:center;min-height:145px;color:var(--quiet)}
@media(max-width:980px){.panels{grid-template-columns:1fr}}
@media(max-width:720px){main{margin:14px auto}.metrics{grid-template-columns:1fr 1fr;row-gap:16px}
.metrics div{padding:0 12px}.metrics div:nth-child(3){border:0}section,article{padding:14px}
b{font-size:23px}h1{font-size:19px}.state{margin-left:0}}
@media(prefers-color-scheme:dark){:root{color-scheme:dark;--text:#edf4ff;--quiet:#b0bfd0;--edge:#364459;
 --surface:#182434;--back:#101b2a;--positive:#5ce2b5;--negative:#ff968d;--blue:#77b7ff}}
"""


def _text(value):
    return escape(str(value)) if value is not None else "—"


def _number(value):
    if isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value):
        return value
    return None


def _fmt(value, suffix=""):
    return f"{value:,.1f}{suffix}" if _number(value) is not None else "—"


def _size(value):
    if _number(value) is None:
        return "—"
    for unit, scale in (("GiB", 2**30), ("MiB", 2**20), ("KiB", 1024)):
        if value >= scale:
            return _fmt(value / scale, " " + unit)
    return f"{value:.0f} B"


def _color(index):
    colors = ("#287ef3", "#0aa58e", "#d78817", "#b369e4", "#e45674")
    return colors[index] if index < len(colors) else f"hsl({index * 137 % 360},62%,50%)"


def _key(index, name):
    return f'<i style="--color:{_color(index)}"></i>{_text(name)}'


def _table(headers, rows):
    heads = "".join(f"<th>{h}</th>" for h in headers)
    cells = "".join("<tr>" + "".join(f"<td>{c}</td>" for c in row) + "</tr>" for row in rows)
    return f'<div class="scroll"><table><thead><tr>{heads}</tr></thead><tbody>{cells}</tbody></table></div>'


def _chart(samples, count):
    if not samples:
        return '<div class="empty">暂无速率采样</div>'
    duration = max(1, max(row[0] for row in samples))
    top = max(1, max(sum(row[1:]) for row in samples))
    step = 10 ** math.floor(math.log10(top / 4))
    limit = 4 * step * math.ceil(top / (4 * step))
    svg = ['<svg viewBox="0 0 648 252" role="img" aria-label="各网卡与合计速率随时间变化，单位 Mbps">']
    for n in range(5):
        y = 16 + 50 * n
        svg.append(f'<path d="M66 {y}H618" stroke="var(--edge)"/>'
                   f'<text x="58" y="{y + 5}" text-anchor="end">{limit * (4 - n) / 4:g}</text>'
                   f'<text x="{66 + n * 138}" y="242" text-anchor="middle">{duration * n / 4:.1f}s</text>')
    for i in range(count + 1):
        total = i == count
        points = []
        for row in samples:
            value = sum(row[1:]) if total else row[i + 1]
            x = 66 + 552 * row[0] / duration
            y = 216 - 200 * value / limit
            points.append(f"{x:.1f},{y:.1f}")
        color = "var(--text)" if total else _color(i)
        dash = ' stroke-dasharray="6 5"' if total else ""
        svg.append(f'<polyline points="{" ".join(points)}" fill="none" stroke="{color}"'
                   f' stroke-width="2.6" stroke-linejoin="round"{dash}/>'
                   f'<circle cx="{x:.1f}" cy="{y:.1f}" r="3" fill="{color}"/>')
    return "".join(svg) + "</svg>"


def _interfaces(names, active, speeds):
    counts = active.get("bytes") or []
    rx = active.get("rx") or []
    known = len(names) == len(counts) and all(_number(v) is not None and v >= 0 for v in counts)
    total = sum(counts) if known else 0
    headers = ["网卡", "Mbps", "已写入", "占比"]
    if rx:
        headers.append("系统接收")
    segments, rows = [], []
    for i, name in enumerate(names):
        amount = counts[i] if i < len(counts) else None
        share = 100 * amount / total if total else None
        if share is not None:
            segments.append(f'<span style="--color:{_color(i)};width:{share:.4f}%"></span>')
        row = [_key(i, name), _fmt(speeds[i]), _size(amount), _fmt(share, "%")]
        if rx:
            row.append(_size(rx[i] if i < len(rx) else None))
        rows.append(row)
    hint = "分流占比按各网卡已写入的字节数计算。"
    if rx:
        hint += "系统接收量含协议开销，也可能包含其他流量。"
    return f'<div class="bar">{"".join(segments)}</div>{_table(headers, rows)}<p>{hint}</p>'


def _integrity(run, expected):
    if expected:
        return run["sha256"] == expected if run.get("sha256") else None
    return True if run.get("valid") is True else None


def _history(runs, checked, expected):
    if not runs:
        return "<p>暂无已结束的下载。</p>"
    groups = {}
    for run in checked:
        if _number(run.get("mbps")) is not None:
            groups.setdefault(run["label"], []).append(run["mbps"])
    rows = []
    headers = ["下载方式", "轮次", "耗时", "有效 Mbps", "各轮中位 Mbps", "SHA-256"]
    show_traffic = any("traffic_ok" in run for run in runs)
    if show_traffic:
        headers.append("网卡流量核对")
    for run in runs:
        label = run.get("label")
        valid = _integrity(run, expected)
        status = ('<span class="good">通过</span>' if valid is True else
                  '<span class="bad">摘要不符</span>' if valid is False else "未验证")
        rows.append([_text(label), _text(run.get("round")), _fmt(run.get("seconds"), " s"),
                     _fmt(run.get("mbps") if run in checked else None),
                     _fmt(median(groups[label]) if label in groups else None), status])
        if show_traffic:
            rows[-1].append("通过" if run.get("traffic_ok") is True else "未确认")
    return _table(headers, rows)


def render(report: dict) -> str:
    """Return one self-contained UTF-8 HTML snapshot. Refresh only while running."""
    status = report.get("status")
    live = status == "running"
    refresh = '<meta http-equiv="refresh" content="1">' if live else ""
    state, tone = {"running": ("进行中", ""), "complete": ("已完成", "good"),
                   "failed": ("运行失败", "bad")}.get(status, ("等待中", ""))
    mode = {"lab": "Linux 隔离实验 · 虚拟网卡", "loopback": "本机回环模拟", "benchmark": "网络实测 · 单卡对照",
            "download": "网络实测 · 聚合下载"}.get(report.get("mode"), "网络诊断")
    names = report.get("interfaces") or []
    runs = report.get("runs") or []
    latest = runs[-1] if runs else {}
    active = report.get("current") or latest
    if status == "complete":
        # Alternating order often ends on the single-path control.
        active = next((r for r in reversed(runs) if r.get("label") == "聚合"), latest)
    samples = [row for row in active.get("samples", []) if len(row) == len(names) + 1
               and all(_number(v) is not None and v >= 0 for v in row)]
    speeds = samples[-1][1:] if samples else [None] * len(names)
    current_speed = _fmt(sum(speeds)) if samples else "—"
    caption = "实时合计" if live and report.get("current") else "最近采样"
    expected = report.get("expected_sha256")
    matched = [r for r in runs if _integrity(r, expected) is True]
    verified = [r for r in matched if r.get("valid") is True]
    effective = _fmt(latest.get("mbps") if latest in verified else None)
    gain = _number(report.get("gain_percent"))
    comparable = {r.get("label") for r in verified
                  if r.get("traffic_ok", True) is True and _number(r.get("mbps")) is not None}
    has_pair = "聚合" in comparable and any(name in comparable for name in names)
    gain_text = f"{gain:+.1f}%" if gain is not None and has_pair else "—"
    gain_tone = "" if gain_text == "—" or gain == 0 else ("good" if gain > 0 else "bad")
    checks = f"{len(matched)} / {len(runs)}" if runs else "—"
    title = f'{_text(active.get("label"))} · 第 {_text(active.get("round"))} 轮' if active else "等待开始"
    keys = "".join(f"<span>{_key(i, name)}</span>" for i, name in enumerate(names))
    result = f'{_text(latest.get("label"))} · 第 {_text(latest.get("round"))} 轮' if runs else "等待完整下载"
    first_label, second_label = title, "最近有效速率"
    if status == "complete" and gain_text != "—":
        rates = {name: median(r["mbps"] for r in verified if r.get("label") == name
                              and r.get("traffic_ok", True) is True and _number(r.get("mbps")) is not None)
                 for name in comparable}
        fastest = max((name for name in names if name in rates), key=rates.get)
        caption, current_speed, first_label = "最快单卡", _fmt(rates[fastest]), _text(fastest)
        second_label, effective, result = "聚合中位数", _fmt(rates["聚合"]), "同一文件 · 相同总连接数"
    note = f'<p role="status">{_text(report["reason"])}</p>' if report.get("reason") else ""
    return f"""<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">{refresh}
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'">
<title>YDM · 多网卡下载诊断</title><style>{_STYLE}</style></head>
<body><main><header><span class="logo">YDM</span><h1>多网卡下载诊断</h1>
<span class="state {tone}">● {state}</span></header>
<div class="meta">{mode}　·　{len(names)} 张网卡　·　{_text(report.get("connections"))} 个连接　·　文件 {_size(report.get("total_bytes"))}</div>
{note}<section class="metrics">
<div><small>{caption} / Mbps</small><b>{current_speed}</b><small>{first_label}</small></div>
<div><small>{second_label} / Mbps</small><b>{effective}</b><small>{result}</small></div>
<div><small>聚合收益</small><b class="{gain_tone}">{gain_text}</b><small>对比最快单卡中位数</small></div>
<div><small>SHA-256 校验</small><b>{checks}</b><small>通过次数 / 已结束次数</small></div>
</section>
<div class="panels"><article>
<div class="heading"><h2>写入速率</h2><small>Mbps</small></div>
<div class="key"><span>┄ 合计</span>{keys}</div>{_chart(samples, len(names))}</article>
<article><div class="heading"><h2>网卡分流</h2><small>最近采样 · {title}</small></div>
{_interfaces(names, active, speeds)}</article></div>
<section><div class="heading"><h2>下载对照</h2><small>仅统计通过 SHA-256 校验的完整下载</small></div>
{_history(runs, verified, expected)}</section></main></body></html>"""
