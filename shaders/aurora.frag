precision highp float;
varying vec2 v_coords;
uniform float alpha;
uniform vec2 size;
uniform float u_time;
uniform float u_zoom;
void main() {
    vec2 p = v_coords;
    float wave = sin(p.x * 5.0 + p.y * 3.0 + u_time * 0.1);
    float light = exp(-pow((p.y - 0.5 - wave * 0.2) * 4.0, 2.0));
    vec3 base = mix(vec3(0.02, 0.04, 0.1), vec3(0.16, 0.06, 0.25), p.x);
    gl_FragColor = vec4(base + light * vec3(0.06, 0.13, 0.2), 1.0) * alpha;
}
