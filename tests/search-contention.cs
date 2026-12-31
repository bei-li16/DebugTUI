// Test-only CPU pressure. No changes to the debugger's priority or timers.
using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;

public sealed class SearchContention : IDisposable
{
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentThread();
    [DllImport("kernel32.dll")] static extern IntPtr SetThreadAffinityMask(IntPtr thread, IntPtr mask);
    [DllImport("kernel32.dll")] static extern bool GetThreadTimes(
        IntPtr thread, out long created, out long exited, out long kernel, out long user);

    struct Sample { public int cpu; public long begin, end, cpu100, maxGap; }
    readonly Thread[] workers;
    readonly Sample[] samples;
    readonly string path;
    volatile bool stop;
    int ready;
    long deadline;
    Exception error;

    static long CpuTime()
    {
        long created, exited, kernel, user;
        if (!GetThreadTimes(GetCurrentThread(), out created, out exited, out kernel, out user))
            throw new InvalidOperationException("Cannot measure worker CPU time");
        return kernel + user;
    }

    public SearchContention(long mask, int count, string file)
    {
        if (count < 1 || count > 10) throw new ArgumentOutOfRangeException("count");
        using (var process = Process.GetCurrentProcess())
        {
            if (process.PriorityClass != ProcessPriorityClass.Normal)
                throw new InvalidOperationException("Use Normal priority for contention tests");
            if (mask <= 0 || (mask & process.ProcessorAffinity.ToInt64()) != mask)
                throw new ArgumentOutOfRangeException("mask");
        }
        var cores = new System.Collections.Generic.List<int>();
        for (int i = 0; i < IntPtr.Size * 8 - 1; i++)
            if ((mask & (1L << i)) != 0) cores.Add(i);
        if (cores.Count != 2) throw new ArgumentException("Select exactly two CPUs");
        path = file;
        workers = new Thread[2 * count];
        samples = new Sample[workers.Length];
        try
        {
            for (int i = 0; i < workers.Length; i++)
            {
                int index = i;
                workers[i] = new Thread(() => Work(index, cores[index % 2]), 262144);
                workers[i].IsBackground = true;
                workers[i].Start();
            }
            long limit = Stopwatch.GetTimestamp() + 10 * Stopwatch.Frequency;
            while (Volatile.Read(ref ready) < workers.Length && !stop && Stopwatch.GetTimestamp() < limit)
                Thread.Sleep(10);
            if (ready != workers.Length || stop)
                throw new InvalidOperationException("Failed to start all contention workers", error);
            Interlocked.Exchange(ref deadline, Stopwatch.GetTimestamp() + 125 * Stopwatch.Frequency);
            Thread.Sleep(650);
        }
        catch { stop = true; throw; }
    }

    void Work(int index, int cpu)
    {
        try
        {
            if (SetThreadAffinityMask(GetCurrentThread(), new IntPtr(1L << cpu)) == IntPtr.Zero)
                throw new InvalidOperationException("Cannot pin contention worker");
            Interlocked.Increment(ref ready);
            while (!stop && Interlocked.Read(ref deadline) == 0) Thread.Sleep(2);
            long until = Interlocked.Read(ref deadline);
            var s = new Sample { cpu = cpu, begin = Stopwatch.GetTimestamp() };
            long initial = CpuTime(), last = s.begin;
            while (!stop && last < until)
            {
                Thread.SpinWait(4000);
                long now = Stopwatch.GetTimestamp();
                s.maxGap = Math.Max(s.maxGap, now - last);
                last = now;
            }
            s.cpu100 = CpuTime() - initial;
            s.end = last;
            samples[index] = s;
        }
        catch (Exception ex) { Interlocked.CompareExchange(ref error, ex, null); stop = true; }
    }

    public void Dispose()
    {
        stop = true;
        foreach (var thread in workers)
            if (!thread.Join(5000)) throw new TimeoutException("Contention worker failed to exit");
        using (var output = new StreamWriter(path))
        {
            output.WriteLine("cpu,begin,end,cpu100,max_gap");
            foreach (var s in samples)
                output.WriteLine("{0},{1},{2},{3},{4}", s.cpu, s.begin, s.end, s.cpu100, s.maxGap);
        }
        if (error != null) throw new InvalidOperationException("Contention worker failed", error);
    }
}
