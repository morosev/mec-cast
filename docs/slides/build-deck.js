// mec-cast architecture deck. Plain, mostly black and white.
// Content is taken from docs/architecture/*, the ADRs, and component READMEs.
const pptx = require("pptxgenjs");
const pres = new pptx();

pres.layout = "LAYOUT_WIDE";           // 13.3 x 7.5 in — set BEFORE adding slides
pres.author = "mec-cast";
pres.title = "mec-cast platform architecture";

// ---- palette: grayscale only -------------------------------------------
const INK = "1A1A1A";      // primary text / borders
const SLATE = "444C52";    // secondary text
const GRAY = "76797C";     // captions
const RULE = "B9BDC0";     // thin borders
const TINT = "F1F2F3";     // card fill
const DEEP = "2B3136";     // emphasis block (the shared spine)
const WHITE = "FFFFFF";

const TITLE_FONT = "Cambria";
const BODY_FONT = "Calibri";

const M = 0.55;            // page margin
const W = 13.33;
const CW = W - 2 * M;      // usable content width = 12.23
const TOP = 1.75;          // first content row

// Evenly spaced columns across the content width. Hand arithmetic here
// previously pushed a box off the slide entirely.
function cols(n, gap) {
  const w = (CW - gap * (n - 1)) / n;
  return Array.from({ length: n }, (_, i) => ({ x: M + i * (w + gap), w }));
}

// ---- helpers ------------------------------------------------------------
function slideBase(title, kicker) {
  const s = pres.addSlide();
  s.background = { color: WHITE };
  s.addText(title, {
    x: M, y: 0.5, w: W - 2 * M, h: 0.6,
    fontFace: TITLE_FONT, fontSize: 32, bold: true, color: INK, margin: 0,
  });
  if (kicker) {
    s.addText(kicker, {
      x: M, y: 1.14, w: W - 2 * M, h: 0.5,
      fontFace: BODY_FONT, fontSize: 13, color: GRAY, italic: true, margin: 0,
    });
  }
  return s;
}

// A labelled component box.
function box(s, o) {
  s.addShape(pres.ShapeType.rect, {
    x: o.x, y: o.y, w: o.w, h: o.h,
    fill: { color: o.dark ? DEEP : (o.plain ? WHITE : TINT) },
    line: { color: o.dark ? DEEP : RULE, width: 1 },
  });
  const fg = o.dark ? WHITE : INK;
  const sub = o.dark ? "D5D8DA" : SLATE;
  s.addText(o.title, {
    x: o.x + 0.12, y: o.y + 0.1, w: o.w - 0.24, h: 0.3,
    fontFace: BODY_FONT, fontSize: o.ts || 13, bold: true, color: fg, margin: 0,
    align: o.align || "left",
  });
  if (o.lines && o.lines.length) {
    s.addText(o.lines.map((t, i) => ({
      text: t,
      options: { breakLine: i < o.lines.length - 1 },
    })), {
      x: o.x + 0.12, y: o.y + 0.42, w: o.w - 0.24, h: o.h - 0.52,
      fontFace: BODY_FONT, fontSize: o.fs || 10.5, color: sub, margin: 0,
      lineSpacingMultiple: 1.08, valign: "top",
    });
  }
}

// Arrow between boxes.
function arrow(s, x1, y1, x2, y2, label) {
  s.addShape(pres.ShapeType.line, {
    x: x1, y: y1, w: x2 - x1, h: y2 - y1,
    line: { color: SLATE, width: 1.25, endArrowType: "triangle" },
  });
  if (label) {
    s.addText(label, {
      x: x1 - 0.15, y: Math.min(y1, y2) - 0.32, w: (x2 - x1) + 0.3, h: 0.28,
      fontFace: BODY_FONT, fontSize: 9, color: GRAY, align: "center", margin: 0,
    });
  }
}

// Explanatory paragraph.
function note(s, x, y, w, h, lines, size) {
  s.addText(lines.map((t, i) => ({
    text: t,
    options: { breakLine: i < lines.length - 1, bold: /^[A-Z][^.]*:$/.test(t) },
  })), {
    x, y, w, h, fontFace: BODY_FONT, fontSize: size || 11.5, color: SLATE,
    margin: 0, lineSpacingMultiple: 1.15, valign: "top",
  });
}

function bullets(s, x, y, w, h, items, size) {
  s.addText(items.map((t, i) => ({
    text: t,
    options: { bullet: true, breakLine: i < items.length - 1 },
  })), {
    x, y, w, h, fontFace: BODY_FONT, fontSize: size || 11.5, color: SLATE,
    margin: 0, paraSpaceAfter: 5, valign: "top",
  });
}

// =========================================================== 1. ARCHITECTURE
{
  const s = slideBase(
    "Architecture overview",
    "An experimentation testbed for industrial communication over private 5G (OCUDU + Open5GS) — used to study large-payload transport, teleoperation latency, and peer-to-edge offload. Precise timing is one instrument, not the purpose."
  );

  const c = cols(3, 0.55);
  const y = TOP, h = 1.30;
  box(s, { x: c[0].x, y, w: c[0].w, h, title: "UE — robot compute", lines: [
    "LiDAR + 5G modem", "ROS2 client publishes PointCloud2",
    "stamps capture_ns, send_ns"] });
  box(s, { x: c[1].x, y, w: c[1].w, h, title: "5G network (lab)", lines: [
    "OCUDU DU and CU, F1 between, USRP", "Open5GS core, UPF / N6",
    "the impairment under test"] });
  box(s, { x: c[2].x, y, w: c[2].w, h, title: "MEC edge server", lines: [
    "ROS2 ingest node", "stamps recv_ns, process_done_ns",
    "processes the cloud"] });

  arrow(s, c[0].x + c[0].w + 0.06, y + h / 2, c[1].x - 0.06, y + h / 2, "Uu");
  arrow(s, c[1].x + c[1].w + 0.06, y + h / 2, c[2].x - 0.06, y + h / 2, "UPF");

  const y2 = 3.26;
  box(s, { x: c[1].x, y: y2, w: c[1].w, h: 0.95, title: "RAN — observed and traced", lines: [
    "JSON taps at DU and CU · E2 xApp with RC", "each packet traced, UE to edge"] });
  box(s, { x: c[2].x, y: y2, w: c[2].w, h: 0.95, title: "Outputs", lines: [
    "per-frame CSV  +  2 s aggregated snapshots", "per-packet paths through the RAN"] });

  box(s, { x: M, y: 4.40, w: CW, h: 0.88, dark: true,
    title: "mec-cast-telemetry — the shared spine",
    lines: ["64-byte TimingEnvelope · DelayStats with exact percentiles · clocks and PTP monitor · lock-free recorder"],
    fs: 11 });

  box(s, { x: M, y: 5.46, w: CW, h: 0.78, plain: true,
    title: "Logging service — PostgreSQL", ts: 12,
    lines: ["Every component posts snapshots here; RUN_ID is the trace_id that joins UE, edge and RAN for one experiment."],
    fs: 11 });

  note(s, M, 6.42, CW, 0.5,
    ["PTP disciplines every measuring host over the management LAN — never the 5G user plane, which carries no time sync. What makes a cross-host delay valid is that both ends trace to the SAME grandmaster, not which daemon gets them there."], 10.5);
}

// ================================================== 2. DEPLOYMENT — LOCAL
{
  const s = slideBase(
    "Deployment — local (development)",
    "One docker network, no hardware. Network impairment is simulated so the pipeline can be exercised end to end on a laptop."
  );

  const c = cols(4, 0.42);
  const h = 1.15, row1 = TOP;
  box(s, { x: c[0].x, y: row1, w: c[0].w, h, title: "lidar-client", lines: ["synthetic PointCloud2", "seed · num_points · rate_hz"] });
  box(s, { x: c[1].x, y: row1, w: c[1].w, h, title: "netem sidecar", lines: ["shares the client netns", "delay · jitter · loss"] });
  box(s, { x: c[2].x, y: row1, w: c[2].w, h, title: "middleware centre", lines: ["zenoh-router or dds-discovery", "MIDDLEWARE picks one"] });
  box(s, { x: c[3].x, y: row1, w: c[3].w, h, title: "edge", lines: ["ingest + processing", "writes CSV"] });

  for (let i = 0; i < 3; i++) {
    arrow(s, c[i].x + c[i].w + 0.05, row1 + h / 2, c[i + 1].x - 0.05, row1 + h / 2);
  }

  const half = cols(2, 0.43);
  const row2 = 3.15;
  box(s, { x: half[0].x, y: row2, w: half[0].w, h: 1.0, title: "logging + postgres", lines: [
    "postgres:16 has no host port — reachable only inside the compose network"] });
  box(s, { x: half[1].x, y: row2, w: half[1].w, h: 1.0, title: "runs/  (bind mount)", lines: [
    "per-frame CSV lands on the host and survives docker compose down"] });

  note(s, half[0].x, 4.40, half[0].w, 2.3, [
    "Bring it all up:",
    "make up-local",
    "MIDDLEWARE=dds make up-local",
    "make logs        make down",
    "",
    "Or one container per terminal:",
    "$COMPOSE up --no-deps <service>",
  ], 11.5);

  bullets(s, half[1].x, 4.40, half[1].w, 2.3, [
    "Two compose files are always passed together so the containers share one network.",
    "The netem sidecar impairs the client's egress — modelling the 5G uplink without touching host networking.",
    "Same containers as the lab; only the composition differs.",
  ], 11.5);
}

// ==================================================== 3. DEPLOYMENT — LAB
{
  const s = slideBase(
    "Deployment — lab testbed",
    "Five roles; the DU and CU may share a host. The impairment is now the real 5G uplink, and clock discipline becomes a hard requirement."
  );

  const c = cols(4, 0.42);
  const h = 1.30, y = TOP;
  box(s, { x: c[0].x, y, w: c[0].w, h, title: "ue", lines: ["lidar-client", "behind the 5G modem", "EDGE_HOST, MIDDLEWARE"] });
  box(s, { x: c[1].x, y, w: c[1].w, h, title: "du · cu", lines: ["du- and cu-collector", "beside OCUDU's DU and CU", "WS :8001 and :8011"] });
  box(s, { x: c[2].x, y, w: c[2].w, h, title: "edge", lines: ["router or DDS server + edge", "the MEC app server", "behind the UPF"] });
  box(s, { x: c[3].x, y, w: c[3].w, h, title: "infra", lines: ["logging + postgres + admin", "trace-join · optional RIC + xApp", "deploy this first"] });

  for (let i = 0; i < 3; i++) {
    arrow(s, c[i].x + c[i].w + 0.05, y + h / 2, c[i + 1].x - 0.05, y + h / 2);
  }

  box(s, { x: M, y: 3.28, w: CW, h: 0.85, dark: true,
    title: "PTP grandmaster — management / backhaul LAN",
    lines: ["One grandmaster for every measuring host; the daemon varies. The lab's 5G system has no 5G-TSN bridge, so the user plane carries no time sync."],
    fs: 11 });

  const h3 = cols(2, 0.43);
  note(s, h3[0].x, 4.38, h3[0].w, 2.4, [
    "Deploy one role to one host:",
    "bash deploy/lab/deploy.sh infra ops@infra-host",
    "",
    "Start order: infra → edge → cu → du → ue",
    "Everything posts to the logging service, and the UE dials the edge's router.",
  ], 11.5);

  bullets(s, h3[1].x, 4.38, h3[1].w, 2.4, [
    "The UE dials out across the UPF — no multicast discovery is possible on a cellular user plane.",
    "Each role mounts /dev/ptp0 so timestamps come from the disciplined hardware clock.",
    "Every snapshot records ptp.reliable, so analysis can filter by clock health after the fact.",
  ], 11.5);
}

// ================================================== 4. INFRA SERVICES
{
  const s = slideBase(
    "Infra services — logging and admin",
    "Two first-party services on the infra host. Logging is where aggregated results land; admin is where runs are started and stopped."
  );

  box(s, { x: M, y: TOP, w: 5.90, h: 2.50, title: "HTTP API  (/api/v1)", lines: [
    "POST /logs      one entry or a batch",
    "GET  /logs      filter by service, level, time, trace_id",
    "GET  /stats     counts by level and service",
    "GET  /health/ready   503 when the database is down",
    "",
    "Batch insert is one round trip regardless of size:",
    "INSERT … SELECT FROM unnest(…)",
  ], fs: 11 });

  box(s, { x: M + 6.33, y: TOP, w: 5.90, h: 2.50, title: "Data model — log_entries", lines: [
    "timestamp · level · service · host · logger · message",
    "context   JSONB, GIN indexed — all metrics live here",
    "trace_id  = RUN_ID, joins every component of one run",
    "severity  numeric mirror of level, so min_level ranks",
    "",
    "Keyset pagination on (timestamp, id) — a walk through a",
    "busy table never skips or duplicates rows.",
  ], fs: 11 });

  box(s, { x: M, y: 4.45, w: 5.90, h: 1.50, title: "Admin — run control plane  (:8099)", lines: [
    "Nodes subscribe over WebSocket on startup and retry every",
    "30 s. Runs are created, started and stopped from a page;",
    "state machine, keep-alive, and workflow diagnostics.",
  ], fs: 11 });

  box(s, { x: M + 6.33, y: 4.45, w: 5.90, h: 1.50, title: "Operational posture — both", lines: [
    "No authentication on either — bind them to the management",
    "LAN only. Admin can start and stop experiments, so its",
    "blast radius is wider than the log store's.",
  ], fs: 11 });

  note(s, M, 6.15, CW, 0.55, [
    "Per-frame samples do NOT go here — that firehose goes to CSV under runs/<RUN_ID>/. Logging holds 2-second aggregated snapshots; admin holds run manifests as files, no database, so the page still works when PostgreSQL is down.",
  ], 11);
}

// ===================================================== 5. ROS2 CLIENT
{
  const s = slideBase(
    "ROS2 on the UE — client and renderer",
    "Two nodes on the robot. Vanilla ROS2 application code; only the middleware underneath is unusual."
  );

  const y = TOP, h = 1.25;
  const q = cols(4, 0.30);
  box(s, { x: q[0].x, y, w: q[0].w, h, title: "1 — generate", lines: ["deterministic cloud from a seed", "capture_ns stamped"] });
  box(s, { x: q[1].x, y, w: q[1].w, h, title: "2 — publish", lines: ["raw, or G-PCC coded", "send_ns stamped last"] });
  box(s, { x: q[2].x, y, w: q[2].w, h, title: "3 — record", lines: ["sender-side CSV", "snapshots to logging"] });
  box(s, { x: q[3].x, y, w: q[3].w, h, title: "4 — render", lines: ["mec_cast/result from the edge", "process_done_ns stamped"] });
  arrow(s, q[0].x + q[0].w + 0.03, y + h / 2, q[1].x - 0.03, y + h / 2);
  arrow(s, q[1].x + q[1].w + 0.03, y + h / 2, q[2].x - 0.03, y + h / 2);
  arrow(s, q[2].x + q[2].w + 0.03, y + h / 2, q[3].x - 0.03, y + h / 2);

  box(s, { x: M, y: 3.15, w: 5.9, h: 1.95, title: "Test vectors are a controlled variable", lines: [
    "seed         42            reproducible contents",
    "num_points   5000          payload size — the main sweep",
    "rate_hz      10.0          publish rate",
    "pattern      lidar_scan    ten shapes: cube, sphere,",
    "                           torus, helix, wireframe, swarm…",
    "                           1.4x to 23.5x voxel compression,",
    "                           which sets the return payload too",
  ], fs: 11 });

  bullets(s, M + 6.4, 3.15, 5.83, 1.95, [
    "The timing envelope rides in-band as a message field, because rclpy exposes no per-publish attachments on either middleware.",
    "The renderer is optional and off by default, so the one-way path stays comparable with campaigns recorded before it existed.",
    "With codec=gpcc both legs travel G-PCC coded. Encoding counts in the sender delay, decoding in processing, and each frame records both on their own (ADR-0014).",
    "pattern=dataset replays a recorded LiDAR dataset instead.",
  ], 11.5);

  note(s, M, 5.40, CW, 1.4, [
    "Both stamps that bound the round trip are taken on this host: capture_ns by the client, process_done_ns by the renderer, off one CLOCK_REALTIME. That makes the renderer's e2e_ns the only end-to-end latency figure in the platform that owes nothing to PTP discipline, and an independent check on the clock offset the one-way metrics depend on.",
  ], 11.5);
}

// ========================================================= 6. EDGE
{
  const s = slideBase(
    "Edge — mec_cast_edge",
    "Runs on the MEC application server. The first line of the callback is a timestamp; everything else follows from it."
  );

  const y = TOP, h = 1.25;
  box(s, { x: M, y, w: 2.85, h, title: "recv_ns", lines: ["stamped on arrival", "before any work"] });
  box(s, { x: M + 3.35, y, w: 2.85, h, title: "process", lines: ["decode, if G-PCC coded", "centroid + voxel count"] });
  box(s, { x: M + 6.7, y, w: 2.85, h, title: "process_done_ns", lines: ["stamped after work"] });
  box(s, { x: M + 10.05, y, w: 2.18, h, title: "record", lines: ["CSV + snapshot", "then optionally reply"] });
  arrow(s, M + 2.91, y + h / 2, M + 3.29, y + h / 2);
  arrow(s, M + 6.26, y + h / 2, M + 6.64, y + h / 2);
  arrow(s, M + 9.61, y + h / 2, M + 9.99, y + h / 2);

  box(s, { x: M, y: 3.15, w: 5.9, h: 2.0, title: "Derived per sample", lines: [
    "network      = recv_ns − send_ns",
    "e2e          = process_done_ns − capture_ns",
    "processing   = process_done_ns − recv_ns",
    "sender       = send_ns − capture_ns",
    "encode, decode = codec time, measured on its own",
    "Statistics: Welford mean and stddev, exact windowed percentiles.",
  ], fs: 11 });

  bullets(s, M + 6.4, 3.15, 5.83, 2.0, [
    "The hot path never blocks: samples go into a bounded lock-free ring, and a writer thread drains it.",
    "A full ring drops the sample and counts it — dropping is always preferable to perturbing the measurement.",
    "A separate uploader thread posts snapshots, so a stalled logging service cannot stall CSV writing.",
    "With publish_result on, the voxel cloud already computed goes back to the UE on mec_cast/result, or coded losslessly on mec_cast/result_gpcc — after record(), so the edge's own sample is never delayed for the renderer's benefit.",
  ], 11.5);

  note(s, M, 5.45, CW, 1.4, [
    "Percentiles are exact over a sliding window, computed by sorting a copy off the hot path — not a streaming estimator. P² was rejected because its error is unbounded on multimodal distributions, and 5G latency under HARQ retransmission is exactly that.",
  ], 11.5);
}

// =================================================== 7. MIDDLEWARE
{
  const s = slideBase(
    "Middleware — Zenoh or Fast DDS",
    "Chosen at deployment, the same on every host. The application stays vanilla ROS2; only the RMW swaps."
  );

  const y = TOP, h = 1.20;
  box(s, { x: M, y, w: 3.4, h, title: "UE nodes", lines: ["dial OUT to the edge host"] });
  box(s, { x: M + 3.9, y, w: 4.3, h, title: "centre on the edge host", lines: ["Zenoh router, or Fast DDS Discovery Server", "unicast only — no multicast anywhere"] });
  box(s, { x: M + 8.7, y, w: 3.53, h, title: "edge node", lines: ["subscribes; same topics, same QoS"] });
  arrow(s, M + 3.46, y + h / 2, M + 3.84, y + h / 2);
  arrow(s, M + 8.26, y + h / 2, M + 8.64, y + h / 2);

  const ty = 3.20;
  box(s, { x: M, y: ty, w: 3.9, h: 2.35, title: "Concern on a 5G link", lines: [
    "", "Links", "Discovery across the UPF", "Data path", "A NAT at the UPF", "Staying on the 5G link",
  ], fs: 11 });
  box(s, { x: M + 4.15, y: ty, w: 3.9, h: 2.35, title: "Zenoh — MIDDLEWARE=zenoh", lines: [
    "", "tcp :7448 (default) · quic :7449",
    "clients of the router",
    "the router relays every sample",
    "traversed: the UE dials out",
    "a client dials one address",
  ], fs: 10.5 });
  box(s, { x: M + 8.3, y: ty, w: 3.93, h: 2.35, title: "Fast DDS — MIDDLEWARE=dds", lines: [
    "", "udp (default) · tcp",
    "Discovery Server :11811, never SPDP",
    "peer to peer RTPS, udp 7400+ or tcp :7410",
    "udp needs a routable UE; tcp dials out",
    "DDS_INTERFACES pins the interfaces",
  ], fs: 10.5 });

  note(s, M, 5.75, CW, 1.2, [
    "One knob per deployment (ADR-0013). The image's entrypoint configures the RMW; the nodes never name one. Each node reports what it runs, the admin shows it per zone and flags a mix, and run.json records it — so Zenoh versus DDS over 5G is a recorded factor of every run, not a rebuild.",
  ], 11.5);
}

// ============================================= 8. PROFILE B — AS BUILT
{
  const s = slideBase(
    "Profile B — WebRTC through a relay on the edge",
    "Video for teleoperation, from a sender on one UE to a receiver on another, measured where the 5G legs meet (ADR-0015)."
  );

  const y = TOP, h = 1.30;
  box(s, { x: M, y, w: 3.4, h, title: "Sender — UE", lines: ["Node app + C++ addon", "synthetic or camera video", "WHIP, over the 5G uplink"] });
  box(s, { x: M + 3.9, y, w: 4.3, h, dark: true, title: "Relay on the MEC edge", lines: [
    "str0m, unmodified: RTP mode, ICE-lite, one UDP port", "forwards without decoding"], fs: 10.5 });
  box(s, { x: M + 8.7, y, w: 3.53, h, title: "Receiver — UE", lines: ["same client, role recv", "renders or headless", "WHEP, over the 5G downlink"] });
  arrow(s, M + 3.46, y + h / 2, M + 3.84, y + h / 2);
  arrow(s, M + 8.26, y + h / 2, M + 8.64, y + h / 2);

  box(s, { x: M, y: 3.28, w: 5.90, h: 1.95, title: "A patched libwebrtc, prebuilt", lines: [
    "The fork stamps every packet with a 16-byte RTP header",
    "extension, capture_ns and send_ns, and makes every frame a",
    "timing frame. Its release workflow builds linux-x64 and",
    "macos-arm64; make fetch-libwebrtc downloads the pinned one.",
  ], fs: 11 });

  box(s, { x: M + 6.33, y: 3.28, w: 5.90, h: 1.95, title: "The relay stays out of the measurement", lines: [
    "It writes the sender's extension back unchanged, so the",
    "receiver measures as it would with no relay, and passes",
    "keyframe requests back to the sender. Clients dial out to it;",
    "it forwards a frame in tens of microseconds.",
  ], fs: 11 });

  note(s, M, 5.45, CW, 1.4, [
    "Limits: no arm64 Linux clients (Chromium ships no clang for that host), no camera on macOS yet, and the relay advertises one address, RELAY_PUBLIC_IP. Peer-to-peer calls through the signaling server stay, as the baseline a relayed call is compared with.",
  ], 11.5);
}

// ============================================== 9. PROFILE B — MEASURED
{
  const s = slideBase(
    "Profile B — three measuring points per frame",
    "Joined on the frame's RTP timestamp, so one video frame splits into its uplink, forwarding, downlink and playout."
  );

  const y = TOP, h = 1.50;
  box(s, { x: M, y, w: 3.4, h, title: "Sender", lines: ["capture_ns, send_ns", "in the RTP extension", "WebRTC stats: bitrate, estimate"] });
  box(s, { x: M + 3.9, y, w: 4.3, h, dark: true, title: "Relay — site 3", lines: [
    "network_ns: the uplink alone", "processing_ns: its forwarding", "jitter, loss and RTT of both legs"], fs: 10.5 });
  box(s, { x: M + 8.7, y, w: 3.53, h, title: "Receiver — site 4", lines: ["e2e_ns: glass-to-glass", "jitter buffer, decode, render", "freezes, NACKs, PLIs"] });
  arrow(s, M + 3.46, y + h / 2, M + 3.84, y + h / 2);
  arrow(s, M + 8.26, y + h / 2, M + 8.64, y + h / 2);

  bullets(s, M, 3.48, 5.90, 1.5, [
    "Per frame: the platform's CSV schema, at the relay and the receiver.",
    "Per stream, every second: WebRTC's own statistics in webrtc.csv at all three, and in the logging service.",
    "tools/media_join.py splits each frame into its legs and attaches the streams' state.",
  ], 11.5);

  bullets(s, M + 6.33, 3.48, 5.90, 1.5, [
    "Under the admin, a run with profile media recruits the relay, a sender and a receiver; the RAN sources join too.",
    "The run's params set the stream and the video's size and rate.",
    "run.json records the stream, the video and the libwebrtc release.",
  ], 11.5);

  note(s, M, 5.2, CW, 1.2, [
    "Every cross-host figure needs PTP on both hosts. WebRTC's clock is not CLOCK_MONOTONIC on macOS, so the fork converts against WebRTC's own clock; a Mac rarely has PTP, the lab's Linux hosts and edge do.",
  ], 11.5);
}

// ================================================= 10. RAN
{
  const s = slideBase(
    "RAN — observed, traced and controlled",
    "The JSON tap for depth, an E2 xApp for the standard path and for control — one data model, so analysis never asks which produced a row."
  );

  const c = cols(3, 0.42);
  const y = TOP, h = 1.62;
  box(s, { x: c[0].x, y, w: c[0].w, h, title: "JSON taps — DU and CU", lines: [
    "OCUDU metrics over WebSocket",
    "per-UE MCS, HARQ, BSR, SNR, scheduler delays",
    "ran-du/kpi.csv + raw reports"] });
  box(s, { x: c[1].x, y, w: c[1].w, h, title: "One RAN data model", lines: [
    "canonical names and units",
    "Rust + Python normalisers, one vector file",
    "tools/ran_join.py: per-frame join"] });
  box(s, { x: c[2].x, y, w: c[2].w, h, title: "E2 xApp — O-SC RIC or FlexRIC", lines: [
    "E2SM-KPM: five DRB metrics, ≥ 1 s",
    "capabilities over an E2Port adapter",
    "ran-kpm/kpi.csv"] });

  arrow(s, c[0].x + c[0].w + 0.05, y + h / 2, c[1].x - 0.05, y + h / 2);
  arrow(s, c[2].x - 0.05, y + h / 2, c[1].x + c[1].w + 0.05, y + h / 2);

  box(s, { x: M, y: 3.62, w: CW, h: 0.92, dark: true,
    title: "Run-scoped RC control — E2SM-RC slice PRB quota",
    lines: ["A ran_policy belongs to a run: every action recorded in control.csv, reverted on stop, failure, replacement, admin loss and after a crash."],
    fs: 11 });

  const h2 = cols(3, 0.42);
  box(s, { x: h2[0].x, y: 4.74, w: h2[0].w, h: 1.42, title: "Cross-checked", lines: [
    "Both sources measure UE throughput; the admin flags a gap.",
    "A 25 % cap read 0.252 in KPM, 0.250 in the JSON tap.",
  ], fs: 10.5 });
  box(s, { x: h2[1].x, y: 4.74, w: h2[1].w, h: 1.42, title: "Packet tracing — ADR-0016", lines: [
    "Taps at UE, F1-U, N3 and N6; an exporter in our OCUDU fork; trace-join joins them.",
    "Per packet and frame: each section's delay, slots, PRBs, retransmissions.",
  ], fs: 10.5 });
  box(s, { x: h2[2].x, y: 4.74, w: h2[2].w, h: 1.42, title: "Not yet verified", lines: [
    "Any of it on the lab DU and CU; tracing ran on the local testbed, whose radio is simulated.",
    "Units marked verify in ran/schema/metrics.md.",
  ], fs: 10.5 });

  note(s, M, 6.32, CW, 0.4, [
    "ADR-0010 keeps both sources; ADR-0011 sets the control rules. Tested end to end against ran-sim, without a radio.",
  ], 11);
}

// ================================================= 11. RAN TRACING
{
  const s = slideBase(
    "RAN — where a point cloud waits",
    "Between the two ROS stamps, eight measuring points see every packet of a cloud, so each section of the path gets its own delay."
  );

  // The middle of docs/diagrams/ran-tracing.png, cropped by build_deck.sh
  // to 2880 x 766.
  const ph = CW * 766 / 2880;
  s.addImage({ path: "ran-tracing-crop.png", x: M, y: TOP, w: CW, h: ph,
    altText: "The 5G path from lidar client to edge node, its measuring points and the delay of each section" });

  const c = cols(3, 0.42);
  const y = TOP + ph + 0.18, h = 1.22;
  box(s, { x: c[0].x, y, w: c[0].w, h, title: "The uplink wait dominates", lines: [
    "262 of 266 ms pass in the UE, waiting for radio grants. The DU's output, F1-U, the CU and the core add about 0.1 ms."], fs: 10.5 });
  box(s, { x: c[1].x, y, w: c[1].w, h, title: "How a packet is recognised", lines: [
    "By a fingerprint of its unchanging bytes outside the RAN, and by PDCP number and tunnel ID inside. The CU sees both."], fs: 10.5 });
  box(s, { x: c[2].x, y, w: c[2].w, h, dark: true, title: "The method, not 5G's speed", lines: [
    "Medians from the local testbed: a simulated radio, all on one machine. Not yet run in the lab."], fs: 10.5 });
}

// ================================================= 12. APPLICATIONS
{
  const s = slideBase(
    "Applications and future work",
    "What an experimentation testbed for industrial communication over private 5G is for."
  );

  const cw = 3.87, ch = 2.05, y = 1.72;
  box(s, { x: M, y, w: cw, h: ch, title: "Industrial robotics", lines: [
    "ROS2 fleets on private 5G instead of cabling or Wi-Fi.",
    "Offloading perception to a MEC server lets robots carry",
    "less compute — but only if the latency budget is known",
    "rather than hoped for.",
  ], fs: 11 });
  box(s, { x: M + cw + 0.31, y, w: cw, h: ch, title: "Teleoperation", lines: [
    "Remote driving, cranes, mining, inspection. The operator",
    "needs a defensible glass-to-glass figure and its tail —",
    "a p99 that occasionally doubles is a safety property,",
    "not a statistic.",
  ], fs: 11 });
  box(s, { x: M + 2 * (cw + 0.31), y, w: cw, h: ch, title: "Vehicle to vehicle / V2X", lines: [
    "Cooperative perception: vehicles sharing point clouds",
    "through an edge server. Sensor sharing is only useful",
    "if the data arrives inside the reaction window, which",
    "is exactly what this measures.",
  ], fs: 11 });

  const y2 = 3.92;
  box(s, { x: M, y: y2, w: cw, h: ch, title: "Other latency-critical uses", lines: [
    "Closed-loop motion control and AGV coordination",
    "Drone swarms and remote inspection",
    "AR / VR assistance on the factory floor",
    "Haptics and force feedback, where budgets are tightest",
  ], fs: 11 });
  box(s, { x: M + cw + 0.31, y: y2, w: cw, h: ch, title: "Near-term platform work", lines: [
    "Campaign: G-PCC at 1 mm and 1 cm over 5G",
    "Latency versus payload-size sweeps",
    "Campaign: Zenoh versus Fast DDS over 5G",
    "Real LiDAR replacing the synthetic source",
  ], fs: 11 });
  box(s, { x: M + 2 * (cw + 0.31), y: y2, w: cw, h: ch, dark: true, title: "Research directions", lines: [
    "PRB reservation for the LiDAR UE, via run-scoped RC",
    "Closed loop: PRBs adjusted from application p99",
    "Network slicing per application class",
    "Correlating MAC-layer events with application tails",
  ], fs: 11 });

  note(s, M, 6.10, CW, 0.55, [
    "The common thread: each of these needs a number someone is willing to defend. Reproducibility artifacts — run identifiers, per-frame CSV and recorded clock health — are what turn a demonstration into evidence.",
  ], 11 );
}

const out = process.argv[2] || "mec-cast-architecture.pptx";
pres.writeFile({ fileName: out }).then(() => console.log("wrote " + out));
