/*{
    "DESCRIPTION": "Filtre : la vidéo du calque vue à travers un prisme (couleurs séparées autour d'un point)",
    "CREDIT": "OZ Mapping",
    "ISFVSN": "2",
    "CATEGORIES": ["Color Effect", "Distortion Effect"],
    "INPUTS": [
        {"NAME": "inputImage", "TYPE": "image"},
        {"NAME": "force", "LABEL": "Force", "TYPE": "float", "DEFAULT": 0.3, "MIN": 0.0, "MAX": 1.0},
        {"NAME": "centre", "LABEL": "Centre", "TYPE": "point2D", "DEFAULT": [0.5, 0.5], "MIN": [0.0, 0.0], "MAX": [1.0, 1.0]},
        {"NAME": "pulsation", "LABEL": "Pulsation", "TYPE": "float", "DEFAULT": 0.3, "MIN": 0.0, "MAX": 1.0}
    ]
}*/

void main() {
    vec2 uv = isf_FragNormCoord;
    vec2 d = uv - centre;
    float k = force * 0.08 * (1.0 + pulsation * sin(TIME * 2.0));
    vec3 col = vec3(0.0);
    vec3 poids = vec3(0.0);
    // Huit lectures étalées du rouge au bleu le long du rayon.
    for (float s = 0.0; s < 8.0; s++) {
        float t = s / 7.0;
        vec3 w = clamp(vec3(1.5 - 3.0 * t, 1.5 - abs(3.0 * t - 1.5), 3.0 * t - 1.5), 0.0, 1.0);
        col += IMG_NORM_PIXEL(inputImage, centre + d * (1.0 + k * (t - 0.5) * 2.0)).rgb * w;
        poids += w;
    }
    gl_FragColor = vec4(col / poids, IMG_THIS_PIXEL(inputImage).a);
}
