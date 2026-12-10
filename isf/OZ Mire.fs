/*{
    "DESCRIPTION": "Mire animée : formes et couleurs franches, pour voir ce que fait un filtre (donnée aux filtres d'un calque sans vidéo)",
    "CREDIT": "OZ Mapping",
    "ISFVSN": "2",
    "CATEGORIES": ["Generator"],
    "INPUTS": []
}*/

vec3 teinte(float t) {
    return 0.5 + 0.5 * cos(6.28318 * (t + vec3(0.0, 0.33, 0.67)));
}

void main() {
    vec2 uv = isf_FragNormCoord;
    float aspect = RENDERSIZE.x / RENDERSIZE.y;
    vec2 p = (uv - 0.5) * vec2(aspect, 1.0);
    float px = 1.5 / RENDERSIZE.y;
    // Fond : dégradé de couleurs qui tourne lentement, damier discret.
    vec3 col = teinte(uv.x * 0.6 + uv.y * 0.3 + TIME * 0.05) * 0.55;
    vec2 c = floor(uv * vec2(8.0 * aspect, 8.0));
    col *= mod(c.x + c.y, 2.0) < 1.0 ? 1.0 : 0.8;
    // Disque qui se promène, anneau et barre qui tournent : des repères nets.
    vec2 d = p - vec2(sin(TIME * 0.7) * 0.5, cos(TIME * 0.9) * 0.25);
    col = mix(col, vec3(1.0, 0.85, 0.2), 1.0 - smoothstep(0.12, 0.12 + px, length(d)));
    float ring = abs(length(p + vec2(0.35 * cos(TIME * 0.4), 0.2 * sin(TIME * 0.5))) - 0.22);
    col = mix(col, vec3(0.1, 0.9, 1.0), 1.0 - smoothstep(0.02, 0.02 + px, ring));
    float a = TIME * 0.6;
    vec2 r = mat2(cos(a), -sin(a), sin(a), cos(a)) * p;
    float bar = max(abs(r.x) - 0.45, abs(r.y) - 0.025);
    col = mix(col, vec3(1.0, 0.2, 0.6), 1.0 - smoothstep(0.0, px, bar));
    gl_FragColor = vec4(col, 1.0);
}
