precision highp float;

const float kScroll = 1.0;
const float kMirrorSpread = 0.58; // upper/lower ribbon gap (lower = closer)

float hash21(vec2 p) {
    p = fract(p * vec2(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}

float hash11(float n) {
    return fract(sin(n * 43758.5453 + n) * 43758.5453);
}

float noise(vec2 p) {
    vec2 i = floor(p);
    vec2 f = fract(p);
    f = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    float a = hash21(i);
    float b = hash21(i + vec2(1.0, 0.0));
    float c = hash21(i + vec2(0.0, 1.0));
    float d = hash21(i + vec2(1.0, 1.0));
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

float fbm(vec2 p) {
    float v = 0.0;
    float a = 0.5;
    for (int i = 0; i < 4; i++) {
        v += a * noise(p);
        p = p * 2.03 + 17.1;
        a *= 0.5;
    }
    return v;
}

vec3 coverAccent(float uvScreenX, float barHeight) {
    float colorMix = smoothstep(0.05, 0.85, uvScreenX);
    vec3 base = mix(u_primary.rgb, u_secondary.rgb, colorMix);
    return mix(base, u_tertiary.rgb, clamp(barHeight, 0.0, 1.0) * 0.40);
}

float scrolledSpecU(float specU, float layerTime, float scrollSpeed) {
    return specU - layerTime * scrollSpeed * kScroll;
}

float specTap(float u) {
    return textureLod(iChannel0, vec2(fract(u), 0.5), 0.0).r;
}

float specKernel(float u, float tap) {
    return (specTap(u - tap) + specTap(u) + specTap(u + tap)) / 3.0;
}

// The seam only covers the outer 11% on either side. Away from it
// the two wrap weights are zero and the wide kernel has zero weight.
float sampleSpec(float specU) {
    float u = fract(specU);
    float tap = 1.0 / 180.0;
    float seamW = 0.11;
    float center = specKernel(u, tap);
    float edge = min(u, 1.0 - u);
    float blended = center;
    if (edge < seamW) {
        float wrap = u < seamW ? u + 1.0 - seamW : u - 1.0 + seamW;
        float weight = u < seamW ? 1.0 - smoothstep(0.0, seamW, u)
                                   : smoothstep(1.0 - seamW, 1.0, u);
        float other = specKernel(wrap, tap);
        float wide = 0.0;
        for (int i = -3; i <= 3; i++) {
            wide += specTap(u + float(i) * tap);
        }
        blended = mix(wide / 7.0, mix(center, other, weight), smoothstep(0.0, seamW, edge));
    }
    return pow(max(blended, 0.001), 0.52);
}

float waveAt(float specU, float amp) {
    float magnitude = sampleSpec(specU);
    // The rotating low bins repeat at the wrap seam on every layer.
    // Preserve the scrolling treble texture there and leave bass motion
    // to the strand envelopes, so a held bass note can't draw a ledge.
    float u = fract(specU);
    float seam = 1.0 - smoothstep(0.055, 0.138, min(u, 1.0 - u));
    if (seam > 0.0) {
        float detail = pow(max(specKernel(specU + 0.42, 1.0 / 180.0), 0.001), 0.52);
        magnitude = mix(magnitude, detail, seam * 0.90);
    }
    return magnitude * amp;
}

float ribbonLine(float y, float waveY, float coreW, float glowK) {
    float dTop = abs(y - waveY);
    float dBot = abs(y + waveY);
    float dist = min(dTop, dBot);
    float core = smoothstep(coreW, 0.0, dist);
    float glow = exp(-dist * glowK) * 0.65;
    return core * 3.2 + glow;
}

vec2 discCenterUv() {
    return (u_disc.xy - 0.5 * iResolution.xy) / iResolution.y;
}

float discRadiusUv() {
    return u_disc.z / iResolution.y;
}

bool discOccluderOn() {
    return u_disc.w > 0.5 && u_disc.z > 0.5;
}

// Estimate the moving bundle from the body of the spectrum, away from
// the bass peak. Keep the original gain, motion and per-layer FFT detail.
// Only individual excursions above the bundle enter the soft knee.
float bundleHeight(float amplitude) {
    float sum = 0.0;
    for (int i = 0; i < 12; ++i) {
        sum += specTap(0.18 + float(i) * 0.065);
    }
    return amplitude * pow(max(sum / 12.0, 0.001), 0.52);
}

const float kKnee = 0.032;
const float kHeadroom = 0.039;
float limitPeak(float h, float bundle) {
    float excess = max(h - bundle - kKnee, 0.0);
    return h - excess * (excess / (excess + kHeadroom));
}

// The side bend is tangent both to the horizontal bundle and to the
// circular path around the vinyl. The same curve anchors rays and sparks.
// Compute in screen units before applying the layer's perspective factor.
vec2 vinylPath(float bundle, float x, float layer, float pulse, float strike) {
    if (!discOccluderOn()) return vec2(bundle, 0.0);
    float dx = abs(x - discCenterUv().x);
    float r = discRadiusUv();
    float bend = 0.41 * r;
    // Fan out on the beat. A band's own onset can also overtake its
    // neighbours without changing the tangent at either shoulder.
    float radius = max(r * (1.025 + 0.055 * pulse), bundle + 0.03 * r)
                 + r * (layer * (0.23 + 0.155 * pulse) + strike * (0.115 + 0.105 * layer));
    float cy = bundle + bend;
    float reach = radius + bend;
    float cx = sqrt(max(reach * reach - cy * cy, 0.0));
    if (dx >= cx) return vec2(bundle, 0.0);

    float arc;
    if (dx * reach <= cx * radius) {
        arc = sqrt(max(radius * radius - dx * dx, 0.0));
    } else {
        float offset = cx - dx;
        arc = cy - sqrt(max(bend * bend - offset * offset, 0.0));
    }
    // Fade down displacement near the rim, leaving a little electric
    // texture on the arcs without letting one strand cross the record.
    float follow = smoothstep(0.0, 0.48 * r, arc - bundle);
    return vec2(arc, follow);
}

float wrapVinyl(float h, float bundle, vec2 path) {
    float delta = limitPeak(h, bundle) - bundle;
    float width = 0.125 * discRadiusUv();
    return path.x + mix(delta, clamp(delta, -width, width) * 0.24, path.y);
}

void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 res = iResolution.xy;
    float aspect = res.x / res.y;
    vec2 uv = (fragCoord - 0.5 * res) / res.y;
    vec2 uvScreen = fragCoord / res;
    float t = iTime;

    float bass   = texture(iChannel0, vec2(0.04, 0.5)).r;
    float mid    = texture(iChannel0, vec2(0.22, 0.5)).r;
    float treble = texture(iChannel0, vec2(0.72, 0.5)).r;
    float bassHit = pow(max(bass, 0.001), 0.45);
    float beat    = pow(bassHit, 1.25);
    float vol     = bassHit + mid * 0.72 + treble * 0.35;
    float energy  = 0.80 + beat * 1.15 + vol * 0.42;

    float specU = uvScreen.x;
    float waveAxisY = discOccluderOn() ? discCenterUv().y : 0.0;
    float symY = abs(uv.y - waveAxisY);
    float baseAmp = 0.28 * energy;
    float bundle = bundleHeight(baseAmp * kMirrorSpread);
    float pulse = clamp(0.35 * beat + 0.85 * u_aesPulse, 0.0, 1.0);
    float strikes[6] = float[6](u_aesKick, u_aesLowMid, u_aesPresence,
                                u_aesBass, u_aesMid, u_aesHigh);

    float mainScroll = t * 0.72;
    float mainU = scrolledSpecU(specU, mainScroll, 0.042);
    float wY = waveAt(mainU, baseAmp * kMirrorSpread);
    wY = wrapVinyl(wY, bundle, vinylPath(bundle, uv.x, 0.0, pulse, 0.0));
    float normH = clamp(wY / max(baseAmp * kMirrorSpread, 0.001), 0.0, 1.0);
    vec3 beamCol = coverAccent(uvScreen.x, normH);

    vec3 col = vec3(0.0);

    for (int i = 0; i < 6; i++) {
        float fI = float(i);
        float depthT = fI / 5.0;
        float zDepth = mix(1.55, 1.0, depthT);
        float scrollSpeed = mix(0.014, 0.055, depthT);
        float layerTime = t * mix(0.46, 0.84, depthT) - fI * 0.028;
        float layerU = scrolledSpecU(specU + (fI - 2.5) * 0.003 * zDepth, layerTime, scrollSpeed);

        float h = waveAt(layerU, baseAmp * kMirrorSpread);
        float n = noise(vec2(layerU * 22.0 + t * 1.8, fI * 1.1));
        h += (n * 2.0 - 1.0) * 0.050 * h;
        float layer = (6.0 - fI) / 6.0;
        float hit = strikes[i];
        // Move each strand's baseline along with its arc. Limit only the
        // scrolling FFT excursion, leaving the band's full attack intact.
        float lift = hit * (0.018 + 0.047 * n) + 0.008 * layer * pulse;
        float base = bundle + lift;
        vec2 path = vinylPath(base, uv.x, layer, pulse, hit);
        h = wrapVinyl(h + lift, base, path) / zDepth;

        float line = ribbonLine(symY / zDepth, h, mix(0.0032, 0.0016, depthT), mix(55.0, 95.0, depthT));
        vec3 layerCol = coverAccent(uvScreen.x, clamp(h / max(baseAmp * kMirrorSpread, 0.001), 0.0, 1.0));
        col += layerCol * line * mix(0.14, 0.42, depthT) * (0.35 + vol * 0.75);
    }

    float trace = ribbonLine(symY, wY, 0.0014, 130.0);
    col += beamCol * trace * (0.55 + beat * 0.55);

    float horizon = exp(-symY * 45.0) * exp(-abs(uv.x) * 0.6);
    col += mix(u_primary.rgb, u_secondary.rgb, 0.45) * horizon * (0.12 + beat * 0.22);

    float peakGate = smoothstep(0.12, 0.35, wY);
    float abovePeak = smoothstep(wY, wY + 0.008, symY);
    float rayFalloff = exp(-(symY - wY) * mix(5.5, 9.0, treble));
    col += beamCol * abovePeak * rayFalloff * peakGate * (0.25 + beat * 0.45);

    float rayCol = exp(-abs(symY - wY) * 18.0) * smoothstep(wY * 0.7, wY, symY);
    col += beamCol * rayCol * peakGate * 0.18;

    vec2 fogUv = vec2(uvScreen.x * 95.0 - t * 12.0 * kScroll, symY * 55.0 + t * 8.0);
    float fog = fbm(fogUv * 0.35);
    float waveMask = exp(-abs(symY - wY) * 10.0) + exp(-symY * 6.0) * 0.35;
    col += beamCol * fog * fog * waveMask * (0.18 + vol * 0.35);

    vec2 pCell = floor(vec2(uvScreen.x * 88.0, symY * 48.0 + 24.0));
    for (int pj = -2; pj <= 2; pj++) {
        for (int pi = -2; pi <= 2; pi++) {
            vec2 c = pCell + vec2(float(pi), float(pj));
            float seed  = hash21(c);
            if (seed < 0.32) continue;
            float seed2 = hash21(c + 19.3);

            float px = clamp((c.x + seed2) / 88.0, 0.0, 1.0);
            float pUx = (px - 0.5) * aspect;
            float dx = uv.x - pUx;
            float width2 = 0.00004 + seed * 0.00008;
            // Gaussian brightness is below exp(-16) beyond this radius.
            // Test X first, before sampling audio or bending around the disc.
            if (dx * dx > 16.0 * width2) continue;
            float spd = 1.5 + seed * 2.2;
            float tau = fract(t * spd + seed2 * 6.28);
            float fall = (1.6 + seed) * tau * tau * 0.5;
            vec2 path = vinylPath(bundle, pUx, 0.0, pulse, 0.0);
            // Bound the entire launch interval before doing FFT taps.
            // limitPeak bounds the displacement to [-bundle, kKnee + kHeadroom].
            // Folding Y about the axis cannot increase that interval.
            float extent = (bundle + kKnee + kHeadroom) * 0.5;
            float gain = 1.0 + (1.3 + beat * 1.1) * tau;
            float center = (path.x - bundle + extent) * gain - fall;
            float gap = abs(symY - abs(center)) - extent * gain;
            if (gap > 0.0 && gap * gap > 16.0 * width2) continue;
            float pxU = scrolledSpecU(px, mainScroll + seed * 0.4, 0.042);
            float surfH = wrapVinyl(waveAt(pxU, baseAmp * kMirrorSpread), bundle, path);
            float force = surfH * (1.3 + beat * 1.1);
            float py = surfH + force * tau - fall;
            py = abs(py);

            float dy = symY - py;
            float dist2 = dx * dx + dy * dy;
            if (dist2 > 16.0 * width2) continue;
            float bokeh = exp(-dist2 / width2);

            col += coverAccent(px, clamp(force / max(baseAmp * kMirrorSpread, 0.001), 0.0, 1.0))
                * bokeh * force * (0.25 + vol * 0.45);
        }
    }

    vec2 flarePos = vec2(0.12, 0.14);
    float flare = exp(-length(uv - flarePos) * 7.5) * (0.35 + beat * 0.55);
    float flareRing = exp(-abs(length(uv - flarePos) - 0.06) * 55.0) * 0.12;
    col += mix(u_secondary.rgb, u_tertiary.rgb, 0.35) * flare;
    col += u_primary.rgb * flareRing * beat;

    float vig = 1.0 - 0.32 * length(uvScreen - 0.5);
    col *= vig;

    fragColor = vec4(col * u_fade, u_fade);
}
