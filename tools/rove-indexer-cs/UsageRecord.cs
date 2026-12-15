using System.Buffers.Binary;

namespace Rove.Indexer;

// #430. A parallel table indexed by occurrence ordinal. No changes to the v3 writer.
enum Usage : uint { Unknown, Read, Write, ReadWrite, Invocation, MethodGroup, Type }

readonly record struct UsageRecord(uint? Caller, Usage Kind)
{
    public const uint FormatVersion = 4;

    public bool IsValid => Kind <= Usage.Type &&
        (Caller is null || (Kind == Usage.Invocation && Caller != uint.MaxValue));

    public void Write(Span<byte> bytes)
    {
        if (bytes.Length != 8 || !IsValid) throw new InvalidDataException("Invalid usage record");
        BinaryPrimitives.WriteUInt32LittleEndian(bytes, Caller ?? uint.MaxValue);
        BinaryPrimitives.WriteUInt32LittleEndian(bytes[4..], (uint)Kind);
    }

    public static UsageRecord Read(ReadOnlySpan<byte> bytes)
    {
        if (bytes.Length != 8) throw new InvalidDataException("Invalid usage size");
        uint caller = BinaryPrimitives.ReadUInt32LittleEndian(bytes);
        var kind = (Usage)BinaryPrimitives.ReadUInt32LittleEndian(bytes[4..]);
        var record = new UsageRecord(caller == uint.MaxValue ? null : caller, kind);
        return record.IsValid ? record : throw new InvalidDataException("Invalid usage record");
    }
}
