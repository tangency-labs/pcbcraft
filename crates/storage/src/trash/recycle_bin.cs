// Recycle Bin helper compiled by Windows PowerShell's Add-Type (see windows.rs, #630).
//
// Windows silently deletes an item permanently when it can't recycle it (network drives, UNC
// paths, items over the Recycle Bin size limit). The Shell's IFileOperation announces each
// delete through PreDeleteItem; when TSF_DELETE_RECYCLE_IF_POSSIBLE (0x80) is missing, the
// sink aborts before the item is touched. Success requires PostDeleteItem to return the new
// Recycle Bin entry. Exit codes are read by windows.rs: 0 recycled, 3 refused, 4 not confirmed.
using System;
using System.Runtime.InteropServices;

namespace PcbcraftRecycle {
  [ComImport, Guid("43826d1e-e718-42ee-bc55-a1e261c37bfe"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  public interface IShellItem {}

  [ComImport, Guid("04b0f1a7-9490-44bc-96e1-4296a31252e2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  public interface IFileOperationProgressSink {
    [PreserveSig] int StartOperations();
    [PreserveSig] int FinishOperations(int hr);
    [PreserveSig] int PreRenameItem(uint f, IShellItem i, [MarshalAs(UnmanagedType.LPWStr)] string n);
    [PreserveSig] int PostRenameItem(uint f, IShellItem i, [MarshalAs(UnmanagedType.LPWStr)] string n, int hr, IShellItem c);
    [PreserveSig] int PreMoveItem(uint f, IShellItem i, IShellItem d, [MarshalAs(UnmanagedType.LPWStr)] string n);
    [PreserveSig] int PostMoveItem(uint f, IShellItem i, IShellItem d, [MarshalAs(UnmanagedType.LPWStr)] string n, int hr, IShellItem c);
    [PreserveSig] int PreCopyItem(uint f, IShellItem i, IShellItem d, [MarshalAs(UnmanagedType.LPWStr)] string n);
    [PreserveSig] int PostCopyItem(uint f, IShellItem i, IShellItem d, [MarshalAs(UnmanagedType.LPWStr)] string n, int hr, IShellItem c);
    [PreserveSig] int PreDeleteItem(uint f, IShellItem i);
    [PreserveSig] int PostDeleteItem(uint f, IShellItem i, int hr, IShellItem c);
    [PreserveSig] int PreNewItem(uint f, IShellItem d, [MarshalAs(UnmanagedType.LPWStr)] string n);
    [PreserveSig] int PostNewItem(uint f, IShellItem d, [MarshalAs(UnmanagedType.LPWStr)] string n, [MarshalAs(UnmanagedType.LPWStr)] string t, uint a, int hr, IShellItem c);
    [PreserveSig] int UpdateProgress(uint total, uint done);
    [PreserveSig] int ResetTimer();
    [PreserveSig] int PauseTimer();
    [PreserveSig] int ResumeTimer();
  }

  [ComImport, Guid("947aab5f-0a5c-4c13-b4d6-4bf7836fc9f8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  public interface IFileOperation {
    void Advise(IFileOperationProgressSink s, out uint c);
    void Unadvise(uint c);
    void SetOperationFlags(uint f);
    void SetProgressMessage([MarshalAs(UnmanagedType.LPWStr)] string m);
    void SetProgressDialog(IntPtr d);
    void SetProperties(IntPtr p);
    void SetOwnerWindow(IntPtr h);
    void ApplyPropertiesToItem(IShellItem i);
    void ApplyPropertiesToItems(IntPtr i);
    void RenameItem(IShellItem i, [MarshalAs(UnmanagedType.LPWStr)] string n, IFileOperationProgressSink s);
    void RenameItems(IntPtr i, [MarshalAs(UnmanagedType.LPWStr)] string n);
    void MoveItem(IShellItem i, IShellItem d, [MarshalAs(UnmanagedType.LPWStr)] string n, IFileOperationProgressSink s);
    void MoveItems(IntPtr i, IShellItem d);
    void CopyItem(IShellItem i, IShellItem d, [MarshalAs(UnmanagedType.LPWStr)] string n, IFileOperationProgressSink s);
    void CopyItems(IntPtr i, IShellItem d);
    void DeleteItem(IShellItem i, IFileOperationProgressSink s);
    void DeleteItems(IntPtr i);
    void NewItem(IShellItem d, uint a, [MarshalAs(UnmanagedType.LPWStr)] string n, [MarshalAs(UnmanagedType.LPWStr)] string t, IFileOperationProgressSink s);
    void PerformOperations();
    [return: MarshalAs(UnmanagedType.Bool)] bool GetAnyOperationsAborted();
  }

  public class Sink : IFileOperationProgressSink {
    public bool Refused; public bool Recycled; public int Failure; public uint PreFlags;
    const int E_ABORT = unchecked((int)0x80004004);
    public int PreDeleteItem(uint f, IShellItem i) { PreFlags = f; if ((f & 0x80) == 0) { Refused = true; return E_ABORT; } return 0; }
    public int PostDeleteItem(uint f, IShellItem i, int hr, IShellItem c) { if (hr >= 0 && c != null) Recycled = true; else if (hr < 0) Failure = hr; return 0; }
    public int StartOperations() { return 0; } public int FinishOperations(int hr) { return 0; }
    public int PreRenameItem(uint f, IShellItem i, string n) { return 0; } public int PostRenameItem(uint f, IShellItem i, string n, int hr, IShellItem c) { return 0; }
    public int PreMoveItem(uint f, IShellItem i, IShellItem d, string n) { return 0; } public int PostMoveItem(uint f, IShellItem i, IShellItem d, string n, int hr, IShellItem c) { return 0; }
    public int PreCopyItem(uint f, IShellItem i, IShellItem d, string n) { return 0; } public int PostCopyItem(uint f, IShellItem i, IShellItem d, string n, int hr, IShellItem c) { return 0; }
    public int PreNewItem(uint f, IShellItem d, string n) { return 0; } public int PostNewItem(uint f, IShellItem d, string n, string t, uint a, int hr, IShellItem c) { return 0; }
    public int UpdateProgress(uint t, uint d) { return 0; } public int ResetTimer() { return 0; } public int PauseTimer() { return 0; } public int ResumeTimer() { return 0; }
  }

  public static class Recycler {
    [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
    static extern void SHCreateItemFromParsingName(string path, IntPtr pbc, [MarshalAs(UnmanagedType.LPStruct)] Guid riid, [MarshalAs(UnmanagedType.Interface)] out IShellItem item);

    // Exit codes: 0 recycled, 3 refused (would delete permanently), 4 not confirmed.
    // The process runs on an STA thread (Windows PowerShell's default), as the Shell requires.
    public static int Run(string path) {
      IShellItem item;
      SHCreateItemFromParsingName(path, IntPtr.Zero, typeof(IShellItem).GUID, out item);
      var op = (IFileOperation)Activator.CreateInstance(Type.GetTypeFromCLSID(new Guid("3ad05575-8857-4850-9277-11b85bdb8e09")));
      // FOF_ALLOWUNDO | FOF_NO_UI | FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE
      op.SetOperationFlags(0x40 | 0x614 | 0x80000 | 0x100000);
      var sink = new Sink();
      op.DeleteItem(item, sink);
      int performHr = 0;
      try { op.PerformOperations(); } catch (COMException e) { performHr = e.HResult; }
      Console.Error.WriteLine(string.Format("flags=0x{0:x} refused={1} recycled={2} failure=0x{3:x8} perform=0x{4:x8}", sink.PreFlags, sink.Refused, sink.Recycled, sink.Failure, performHr));
      if (sink.Refused) return 3;
      return (performHr == 0 && sink.Recycled) ? 0 : 4;
    }
  }
}
