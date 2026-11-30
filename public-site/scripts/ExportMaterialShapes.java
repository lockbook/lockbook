/*
 * Shape parameters and repetition algorithm derived from AndroidX MaterialShapes.kt.
 * Copyright 2024 The Android Open Source Project
 * Licensed under the Apache License, Version 2.0. See ../static/android/shapes/LICENSE.txt.
 * This exporter emits static SVGs: no geometry library is shipped to the browser.
 */
import androidx.graphics.shapes.*;
import java.nio.file.*;
import java.util.*;

public class ExportMaterialShapes {
    record Point(float x, float y, float radius, float smoothing) {}
    static Point p(double x, double y, double radius) { return p(x, y, radius, 0); }
    static Point p(double x, double y, double radius, double smoothing) {
        return new Point((float)x, (float)y, (float)radius, (float)smoothing);
    }
    static RoundedPolygon polygon(int reps, boolean mirror, Point... points) {
        List<Float> vertices = new ArrayList<>();
        List<CornerRounding> corners = new ArrayList<>();
        int count = mirror ? reps * 2 : reps;
        for (int repeat = 0; repeat < count; repeat++) {
            for (int index = 0; index < points.length; index++) {
                int i = mirror && repeat % 2 == 1 ? points.length - index - 1 : index;
                if (mirror && i == 0 && repeat % 2 == 1) continue;
                Point point = points[i];
                double angle = Math.atan2(point.y - .5, point.x - .5);
                double distance = Math.hypot(point.x - .5, point.y - .5);
                double rotation = 2 * Math.PI * repeat / count;
                if (mirror && repeat % 2 == 1) {
                    double first = Math.atan2(points[0].y - .5, points[0].x - .5);
                    angle = 2 * Math.PI / count - angle + 2 * first;
                }
                vertices.add((float)(.5 + Math.cos(angle + rotation) * distance));
                vertices.add((float)(.5 + Math.sin(angle + rotation) * distance));
                corners.add(new CornerRounding(point.radius, point.smoothing));
            }
        }
        float[] xy = new float[vertices.size()];
        for (int i = 0; i < xy.length; i++) xy[i] = vertices.get(i);
        return RoundedPolygonKt.RoundedPolygon(xy, new CornerRounding(), corners, .5f, .5f).normalized();
    }
    static String n(float value) { return String.format(Locale.ROOT, "%.6f", value); }
    static void write(Path folder, String name, RoundedPolygon polygon) throws Exception {
        RoundedPolygon normalized = polygon.normalized();
        List<Cubic> curves = normalized.getCubics();
        float[] bounds = normalized.calculateBounds(new float[4], false);
        String box = n(bounds[0]) + " " + n(bounds[1]) + " " + n(bounds[2] - bounds[0]) + " " + n(bounds[3] - bounds[1]);
        StringBuilder path = new StringBuilder("M").append(n(curves.get(0).getAnchor0X())).append(' ').append(n(curves.get(0).getAnchor0Y()));
        for (Cubic c : curves) path.append("C").append(n(c.getControl0X())).append(' ').append(n(c.getControl0Y())).append(' ')
            .append(n(c.getControl1X())).append(' ').append(n(c.getControl1Y())).append(' ')
            .append(n(c.getAnchor1X())).append(' ').append(n(c.getAnchor1Y()));
        path.append('Z');
        Files.writeString(folder.resolve(name + ".svg"), "<!-- AndroidX MaterialShapes; Apache-2.0. See LICENSE.txt. -->\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"" + box + "\" preserveAspectRatio=\"none\"><path d=\"" + path + "\"/></svg>\n");
    }
    public static void main(String[] args) throws Exception {
        Path out = Path.of(args[0]);
        Files.createDirectories(out);
        write(out, "circle", ShapesKt.circle(RoundedPolygon.Companion, 10));
        write(out, "slanted", polygon(2, false, p(.926,.970,.189,.811), p(-.021,.967,.187,.057)));
        write(out, "diamond", polygon(2, false, p(.500,1.096,.151,.524), p(.040,.500,.159)));
        write(out, "fan", polygon(1, false, p(1.004,1,.148,.417), p(0,1,.151), p(0,-.003,.148), p(.978,.020,.803)));
        write(out, "clamshell", polygon(2, false, p(.171,.841,.159), p(-.020,.500,.140), p(.170,.159,.159)));
        write(out, "cookie4", polygon(4, false, p(1.237,1.236,.258), p(.500,.918,.233)));
        write(out, "very-sunny", polygon(8, false, p(.500,1.080,.085), p(.358,.843,.085)));
        write(out, "clover4", polygon(4, true, p(.500,.074,0), p(.725,-.099,.476)));
        write(out, "flower", polygon(8, true, p(.370,.187,0), p(.416,.049,.381), p(.479,.001,.095)));
    }
}
