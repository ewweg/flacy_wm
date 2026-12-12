precision highp float;
varying vec2 v_coords;
uniform float alpha;
uniform vec2 size;
uniform float u_event;
uniform float u_progress;
void main() {
    vec2 p = (v_coords - 0.5) * vec2(size.x / size.y, 1.0);
    float ring = exp(-pow((length(p) - u_progress * 0.8) * 55.0, 2.0));
    float a = ring * (1.0 - u_progress) * 0.16 * step(0.5, u_event);
    gl_FragColor = vec4(vec3(0.5, 0.75, 1.0) * a, a) * alpha;
}
