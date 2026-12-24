float seg(in vec2 p, in vec2 a, in vec2 b) {
    vec2 pa = p-a, ba = b-a;
    float h = clamp( dot(pa,ba)/dot(ba,ba), 0.0, 1.0 );
    return length( pa - ba*h );
}

float hash(float n) { return fract(sin(n) * 43758.5453123); }

vec3 coverGradientBackground(vec2 uvScreen) {
    float blendMid = smoothstep(0.0, 0.55, uvScreen.y);
    float blendTop = smoothstep(0.45, 1.0, uvScreen.y);
    return mix(mix(u_primary, u_secondary, blendMid), u_tertiary, blendTop);
}

float noise(vec2 p) {
    vec2 i = floor(p);
    vec2 f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    float n = i.x + i.y * 57.0;
    return mix(mix(hash(n), hash(n + 1.0), f.x),
               mix(hash(n + 57.0), hash(n + 58.0), f.x), f.y);
}

float fbm(vec2 p) {
    float f = 0.0;
    f += 0.5000 * noise(p); p = p * 2.02;
    f += 0.2500 * noise(p); p = p * 2.03;
    f += 0.1250 * noise(p); p = p * 2.01;
    f += 0.0625 * noise(p);
    return f / 0.9375;
}

void mainImage( out vec4 fragColor, in vec2 fragCoord )
{
    vec2 res = iResolution.xy;
    // Anchor the ambience to the movable record. Leave the canvas unchanged when hidden.
    bool vinyl = u_disc.w > 0.5;
    vec2 origin = vinyl ? u_disc.xy : 0.5 * res;
    vec2 uv = (fragCoord - origin) / (vinyl ? max(4.0 * u_disc.z, 1.0) : res.y);
    vec2 uvScreen = fragCoord.xy / res;

    // Soft cover-color gradient background only (~40% opacity).
    vec3 col = coverGradientBackground(uvScreen) * 0.4;

    // --- Circular Spectrum Mapping ---
    float a = atan(uv.y, uv.x);
    float d = length(uv);
    // Unit direction avoids atan branch-cut seams in spatial noise.
    vec2 dir = d > 1e-4 ? uv / d : vec2(1.0, 0.0);

    // Balanced Mirrored Mapping: ensures symmetry across all quadrants.
    // We shift the mapping by 45 degrees and use a power transform to expand
    // the treble regions visually, making the circular shape more stable.
    float normAngle = pow(abs(cos(a + 0.78539)), 0.7);

    // Sample the spectrum
    float rawHeight = texture(iChannel0, vec2(normAngle, 0.5)).r;

    // Visually normalize: dampen the overwhelming bass intensity (near normAngle=0)
    // and compress the response to make high frequencies more visible.
    float barHeight = pow(rawHeight, 0.8) * (0.6 + 0.4 * normAngle);
    float bass = texture(iChannel0, vec2(0.05, 0.5)).r;

    // --- Electricity Effect (foreground, unchanged palette) ---
    // Create multiple electric arcs
    for (int i = 0; i < 3; i++) {
        float it = float(i);
        float t = iTime * (1.0 + it * 0.2);

        // Jittery polar coordinates (use dir, not angle, to avoid the atan seam)
        float noiseVal = fbm(dir * 3.0 + vec2(0.0, t + it));
        // In record coordinates the opaque disc ends at 0.25. Keep the
        // quiet arc outside it and leave headroom for the spectrum.
        float radius = vinyl
            ? 0.265 + 0.17 * barHeight + 0.095 * noiseVal
            : 0.2 + 0.3 * barHeight + 0.1 * noiseVal;

        // Distance to the jittery circle arc
        float arcDist = abs(d - radius);

        // Electricity "glow" and sharpness
        float intensity = 0.002 / (arcDist + 0.005);
        intensity *= (1.0 - smoothstep(0.0, 0.4, arcDist));

        // Flicker based on noise
        float flicker = step(0.5, noise(vec2(t * 10.0, it)));
        float energy = vinyl ? (1.25 + 0.75 * barHeight) : (0.5 + barHeight);
        col += u_primary.rgb * intensity * (0.65 + 0.35 * flicker) * energy;
    }

    // --- Electric Spikes ---
    // Random radial spikes of electricity
    float spikes = fbm(dir * 10.0 + vec2(iTime * 5.0, iTime * 2.5));
    float spikeIntensity = smoothstep(0.7 - barHeight * 0.3, 1.0, spikes);
    col += u_primary.rgb * spikeIntensity * (0.2 / (d + 0.1)) * (barHeight + 0.2);

    // --- Central Glow ---
    col += u_primary.rgb * (0.02 / (d + 0.01)) * (bass + 0.2);

    // Add some random "sparks"
    float sparks = hash(dot(uv, vec2(12.9898, 78.233)) + iTime);
    if (sparks > 0.99 && d < 0.5 * barHeight + 0.2) {
        col += vec3(1.0) * bass;
    }

    if (vinyl) {
        float halo = 1.0 - smoothstep(0.25, 0.48, d);
        col *= 0.78 + 0.22 * halo;
    }
    fragColor = vec4(col * u_fade, 1.0);
}