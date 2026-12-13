// Reconstruct along the contour at the original 2D pixel pitch, even
// when the PVR renders the scene at a higher internal resolution.
in vec2 vTex;
out vec4 fragColor;

float light(vec3 c) {
    return dot(c, vec3(0.299, 0.587, 0.114));
}

void main() {
    vec2 px = 1.0 / min(TextureSize, vec2(640.0, 480.0));
    vec3 c = texture(Texture, vTex).rgb;
    vec3 nw = texture(Texture, vTex - px).rgb;
    vec3 ne = texture(Texture, vTex + px * vec2(1.0, -1.0)).rgb;
    vec3 sw = texture(Texture, vTex + px * vec2(-1.0, 1.0)).rgb;
    vec3 se = texture(Texture, vTex + px).rgb;
    vec2 grad = vec2(light(ne + se - nw - sw), light(sw + se - nw - ne));
    float strength = length(grad);
    vec2 along = vec2(-grad.y, grad.x) / max(strength, 0.001) * px;
    // A narrow inner pair preserves thin strokes. Reject the wider pair
    // where it would pull another contour into the current one.
    vec3 a = texture(Texture, vTex + along * 0.55).rgb;
    vec3 b = texture(Texture, vTex - along * 0.55).rgb;
    vec3 d = texture(Texture, vTex + along * 1.35).rgb;
    vec3 e = texture(Texture, vTex - along * 1.35).rgb;
    vec3 inner = (a + b + c) / 3.0;
    vec3 outer = (d + e) * 0.5;
    float keep = 1.0 - smoothstep(0.12, 0.52, abs(light(outer - inner)));
    vec3 contour = mix(inner, outer, keep * 0.38);
    float edge = smoothstep(0.04, 0.32, strength);
    fragColor = vec4(mix(c, contour, edge), 1.0);
}
