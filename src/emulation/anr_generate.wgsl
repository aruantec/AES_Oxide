// AruanNR frame generation | Copyright (c) 2026 aruantec
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
// The picture halfway between the previous and the current raw frame, in
// one pass. Symmetric patch matching: for a half-motion h, the previous
// frame at p - h is compared with the current frame at p + h over a 3-tap
// patch along the motion axis. Candidates: each axis, motion -4..4 source
// pixels in 1-pixel steps (h in half pixels). A pixel takes the midpoint of
// its best match only when that match is clearly better than standing
// still, small in absolute terms and unique. Static pixels (HUD, still
// background), ambiguous matches (flat areas, repeating patterns), cuts and
// unmatched motion show the current frame. The second pass handles
// diagonal and larger translations up to 16 source pixels.
// Needs anr.wgsl (anr_rgb) and anr_temporal.wgsl (anr_read, anr_peak).

fn anr_gen_diff(a: vec3f, b: vec3f) -> f32 {
    let d = abs(a - b);
    return d.r + d.g + d.b;
}

// When the narrow search fails, test a wider cross and diagonals.
// Compare the centre first, then verify promising matches over an
// independent four-sided patch. Reject flat matches (no unique edge).
fn anr_wide(tex: texture_2d<f32>, prev: texture_2d<f32>, smp: sampler,
            p: vec2f, px: vec2f, lo: vec2f, hi: vec2f, spatial: vec4f) -> vec4f {
    let current = anr_read(tex,smp,p,lo,hi);
    let old = anr_read(prev,smp,p,lo,hi);
    let delta = anr_gen_diff(current,old);
    if (delta < 0.075) { return spatial; }
    let offsets = array<vec2f,8>(vec2f(1,0),vec2f(0,1),vec2f(-1,0),vec2f(0,-1),
        vec2f(1,1),vec2f(1,-1),vec2f(-1,1),vec2f(-1,-1));
    let radii = array<f32,5>(0.5,1.0,2.0,4.0,8.0);
    var best = 1e5;
    var second = 1e5;
    var colour = spatial.rgb;
    for (var i = 0; i < 5; i++) {
        // Small cardinal motions were already tested.
        for (var k = select(0,4,i<3); k < 8; k++) {
            let h = offsets[k]*radii[i]*px;
            let a = anr_read(prev,smp,p-h,lo,hi);
            let b = anr_read(tex,smp,p+h,lo,hi);
            let center = anr_gen_diff(a,b);
            if (center > min(0.12,0.35*delta)) { continue; }
            var cost = center*2.0;
            var detail = 0.0;
            for (var n = 0; n < 4; n++) {
                let t = offsets[n]*px*1.5;
                let x = anr_read(prev,smp,p-h+t,lo,hi);
                let y = anr_read(tex,smp,p+h+t,lo,hi);
                cost += anr_gen_diff(x,y);
                detail += anr_gen_diff(x,a);
            }
            if (detail < 0.12) { continue; }
            if (cost < best) {
                second = best;
                best = cost;
                colour = (a+b)*0.5;
            } else { second = min(second,cost); }
        }
    }
    if (best > min(0.42,delta) || second < best*1.35+0.035) { return spatial; }
    return vec4f(colour,spatial.a);
}

fn anr_generate(tex: texture_2d<f32>, prev: texture_2d<f32>, smp: sampler,
                uv: vec2f, footprint: vec2f, lo: vec2f, hi: vec2f,
                amount: f32, integer_origin: f32) -> vec4f {
    let spatial = anr_rgb(tex, smp, uv, footprint, lo, hi, amount, integer_origin);
    if (amount <= 0.0) { return spatial; }
    let px = 1.0 / vec2f(textureDimensions(tex));
    let phase = clamp((1.0 - footprint) * 0.5, vec2f(0.0), vec2f(0.5));
    let p = clamp(uv + px * phase * integer_origin, lo, hi);
    // An unchanged pixel stays as it is: HUD, text, still background. Most
    // of a typical picture leaves here after two reads.
    if (anr_peak(anr_read(tex, smp, p, lo, hi) - anr_read(prev, smp, p, lo, hi)) < 0.008) {
        return spatial;
    }

    // Both frames along each axis, offsets -3..3 source pixels in half
    // pixels (index i = offset * 2 + 6). Every candidate's patch is in here.
    var cx: array<vec3f, 13>;
    var ox: array<vec3f, 13>;
    var cy: array<vec3f, 13>;
    var oy: array<vec3f, 13>;
    for (var i = 0; i < 13; i++) {
        let o = f32(i - 6) * 0.5;
        let dx = vec2f(o * px.x, 0.0);
        let dy = vec2f(0.0, o * px.y);
        cx[i] = anr_read(tex, smp, p + dx, lo, hi);
        ox[i] = anr_read(prev, smp, p + dx, lo, hi);
        cy[i] = anr_read(tex, smp, p + dy, lo, hi);
        oy[i] = anr_read(prev, smp, p + dy, lo, hi);
    }
    // cost[axis * 9 + s + 4] for h = s / 2 pixels: current at p + h + t,
    // previous at p - h + t, t in -1..1 along the same axis.
    var cost: array<f32, 18>;
    for (var axis = 0; axis < 2; axis++) {
        for (var s = -4; s <= 4; s++) {
            var c = 0.0;
            for (var t = -1; t <= 1; t++) {
                let ci = s + 2 * t + 6;
                let oi = 2 * t - s + 6;
                if (axis == 0) {
                    c += anr_gen_diff(cx[ci], ox[oi]);
                } else {
                    c += anr_gen_diff(cy[ci], oy[oi]);
                }
            }
            cost[axis * 9 + s + 4] = c;
        }
    }
    var bi = 0;
    var best = 1e9;
    for (var i = 0; i < 18; i++) {
        if (i % 9 == 4) { continue; }
        if (cost[i] < best) {
            best = cost[i];
            bi = i;
        }
    }
    // The runner-up must be a different motion: the neighbouring half step
    // of the winner matches nearly as well by construction.
    var second = 1e9;
    for (var i = 0; i < 18; i++) {
        if (i % 9 == 4 || (i / 9 == bi / 9 && abs(i - bi) <= 1)) { continue; }
        second = min(second, cost[i]);
    }
    let axis = bi / 9;
    let still = cost[axis * 9 + 4];
    // Reliable only: well under standing still (HUD edges over moving
    // backgrounds keep zero motion), a close match (cuts fail here), and
    // unique (flat areas and short periods fall back).
    if (best > 0.3 || best > 0.5 * still || second < best * 1.5 + 0.03) {
        return anr_wide(tex,prev,smp,p,px,lo,hi,spatial);
    }
    let s = f32(bi % 9 - 4) * 0.5;
    let h = select(vec2f(0.0, s * px.y), vec2f(s * px.x, 0.0), axis == 0);
    let mid = 0.5 * (anr_read(prev, smp, p - h, lo, hi) + anr_read(tex, smp, p + h, lo, hi));
    return vec4f(mid, spatial.a);
}
