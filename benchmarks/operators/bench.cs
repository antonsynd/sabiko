// Operators on user types and generic arithmetic; see bench.sabi.
using System;
using System.Numerics;

readonly struct Residue :
    IAdditionOperators<Residue, Residue, Residue>,
    ISubtractionOperators<Residue, Residue, Residue>,
    IMultiplyOperators<Residue, Residue, Residue>,
    IUnaryNegationOperators<Residue, Residue>,
    IComparisonOperators<Residue, Residue, bool>
{
    const long Prime = 1_000_003;
    public readonly long Value;

    public Residue(long value) => Value = value;

    public static Residue operator +(Residue a, Residue b) => new Residue((a.Value + b.Value) % Prime);
    public static Residue operator -(Residue a, Residue b) => new Residue((a.Value - b.Value + Prime) % Prime);
    public static Residue operator *(Residue a, Residue b) => new Residue(a.Value * b.Value % Prime);
    public static Residue operator -(Residue a) => new Residue((Prime - a.Value) % Prime);

    public static bool operator ==(Residue a, Residue b) => a.Value == b.Value;
    public static bool operator !=(Residue a, Residue b) => a.Value != b.Value;
    public static bool operator <(Residue a, Residue b) => a.Value < b.Value;
    public static bool operator >(Residue a, Residue b) => a.Value > b.Value;
    public static bool operator <=(Residue a, Residue b) => a.Value <= b.Value;
    public static bool operator >=(Residue a, Residue b) => a.Value >= b.Value;
    public override bool Equals(object? other) => other is Residue r && r == this;
    public override int GetHashCode() => Value.GetHashCode();
}

readonly struct Vec3<T>
    where T : struct, IAdditionOperators<T, T, T>, IMultiplyOperators<T, T, T>, IUnaryNegationOperators<T, T>
{
    public readonly T X, Y, Z;

    public Vec3(T x, T y, T z)
    {
        X = x;
        Y = y;
        Z = z;
    }

    public static Vec3<T> operator +(Vec3<T> a, Vec3<T> b) => new Vec3<T>(a.X + b.X, a.Y + b.Y, a.Z + b.Z);
    public static Vec3<T> operator *(Vec3<T> a, T by) => new Vec3<T>(a.X * by, a.Y * by, a.Z * by);
    public static Vec3<T> operator -(Vec3<T> a) => new Vec3<T>(-a.X, -a.Y, -a.Z);
}

static class Program
{
    const long Folds = 2_000_000;
    const long Steps = 8_000_000;

    static T Dot<T>(Vec3<T> a, Vec3<T> b)
        where T : struct, IAdditionOperators<T, T, T>, IMultiplyOperators<T, T, T>, IUnaryNegationOperators<T, T>
        => a.X * b.X + a.Y * b.Y + a.Z * b.Z;

    static T Larger<T>(T a, T b) where T : IComparisonOperators<T, T, bool> => b > a ? b : a;

    static void Fold()
    {
        var step = new Vec3<Residue>(new Residue(48271), new Residue(69621), new Residue(16807));
        var v = new Vec3<Residue>(new Residue(1), new Residue(2), new Residue(3));
        var sum = new Residue(0);
        var largest = sum;
        for (long i = 0; i < Folds; i++)
        {
            var dot = Dot(v, step);
            v = -v * dot + step;
            sum += dot - v.X;
            largest = Larger(largest, sum);
        }
        Console.WriteLine(sum.Value);
        Console.WriteLine(largest.Value);
        Console.WriteLine(Dot(v, v).Value);
    }

    static void Spring()
    {
        const double dt = 0.001;
        var position = new Vec3<double>(1.0, 2.0, -0.5);
        var velocity = new Vec3<double>(0.0, 0.5, 1.0);
        var largest = 0.0;
        for (long i = 0; i < Steps; i++)
        {
            velocity += -position * dt;
            position += velocity * dt;
            largest = Larger(largest, Dot(position, position));
        }
        Console.WriteLine((long)(Dot(velocity, velocity) * 1000000.0));
        Console.WriteLine((long)(largest * 1000000.0));
    }

    static void Main()
    {
        Fold();
        Spring();
    }
}
