/* hand-written config.h for vendored libxml2 2.14.6 (macOS / Linux with clang/gcc, Windows with MSVC) */
#define HAVE_DECL_GETENTROPY 0
#define HAVE_DECL_GLOB 0
#define HAVE_DECL_MMAP 0
#define HAVE_STDINT_H 1
#if defined(_WIN32)
  /* Windows: random seed from BCryptGenRandom (dict.c), threads from <windows.h> */
  #if defined(_MSC_VER)
    #define XML_THREAD_LOCAL __declspec(thread)
  #else
    #define XML_THREAD_LOCAL _Thread_local
    #define HAVE_FUNC_ATTRIBUTE_DESTRUCTOR 1
  #endif
#else
  #define HAVE_FUNC_ATTRIBUTE_DESTRUCTOR 1
  #define HAVE_POLL_H 1
  #define XML_THREAD_LOCAL _Thread_local
#endif
