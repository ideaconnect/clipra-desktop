// Clipra's bridge to Marian NMT (ADR 0005, mobile ADR 0007), ported from the mobile
// ml/translate/src/main/cpp/marian_jni.cpp: loads one translation direction (a Firefox
// Translations model, its SentencePiece vocabulary and its lexical shortlist) and translates
// lines of UTF-8 text. A C interface, so the Rust FFI (src/translate/ffi.rs) never sees C++.

#include <cstddef>
#include <cstdlib>
#include <cstring>
#include <exception>
#include <mutex>
#include <sstream>
#include <string>
#include <vector>

#include "common/config.h"
#include "common/logging.h"
#include "common/utils.h"
#include "translator/beam_search.h"
#include "translator/translator.h"

namespace {

using namespace marian;

// One direction on the CPU, as marian-decoder sets it up (Translate in
// translator/translator.h, MIT): unlike TranslateService, the graph runs once after the model
// is loaded, which prepares its int8 weights. Batches run on the calling thread.
class Translator {
 public:
  explicit Translator(Ptr<Options> options) : options_(New<Options>(options->clone())) {
    options_->set("inference", true, "shuffle", "none");
    auto vocabPaths = options_->get<std::vector<std::string>>("vocabs");
    auto maxVocabs = options_->get<std::vector<int>>("dim-vocabs");
    for (size_t i = 0; i + 1 < vocabPaths.size(); ++i) {
      auto vocab = New<Vocab>(options_, i);
      vocab->load(vocabPaths[i], maxVocabs[i]);
      srcVocabs_.push_back(vocab);
    }
    trgVocab_ = New<Vocab>(options_, vocabPaths.size() - 1);
    trgVocab_->load(vocabPaths.back());
    if (options_->hasAndNotEmpty("shortlist")) {
      auto file = options_->get<std::vector<std::string>>("shortlist")[0];
      bool shared = vocabPaths.front() == vocabPaths.back();
      if (data::isBinaryShortlist(file)) {
        shortlist_ = New<data::BinaryShortlistGenerator>(options_, srcVocabs_.front(), trgVocab_,
                                                         0, 1, shared);
      } else {
        shortlist_ = New<data::LexicalShortlistGenerator>(options_, srcVocabs_.front(),
                                                          trgVocab_, 0, 1, shared);
      }
    }
    std::vector<std::vector<io::Item>> items;
    for (auto& model : options_->get<std::vector<std::string>>("models")) {
      items.push_back(io::loadItems(model));
    }
    graph_ = New<ExpressionGraph>(true);
    auto precision = options_->get<std::vector<std::string>>("precision", {"float32"});
    graph_->setDefaultElementType(typeFromString(precision.empty() ? "float32" : precision[0]));
    graph_->setDevice(Config::getDevices(options_)[0]);
    graph_->getBackend()->configureDevice(options_);
    graph_->reserveWorkspaceMB(options_->get<size_t>("workspace"));
    scorers_ = createScorers(options_, items);
    for (auto& scorer : scorers_) {
      scorer->init(graph_);
      if (shortlist_) scorer->setShortlistGenerator(shortlist_);
    }
    graph_->forward();
  }

  std::string run(const std::string& input) {
    auto corpus = New<data::TextInput>(std::vector<std::string>({input}), srcVocabs_, options_);
    data::BatchGenerator<data::TextInput> batches(corpus, options_, nullptr, false);
    auto collector = New<StringCollector>(true);
    auto printer = New<OutputPrinter>(options_, trgVocab_);
    batches.prepare();
    for (auto batch : batches) {
      auto search = New<BeamSearch>(options_, scorers_, trgVocab_);
      for (auto history : search->search(graph_, batch)) {
        std::stringstream best1;
        std::stringstream bestn;
        printer->print(history, best1, bestn);
        collector->add(static_cast<long>(history->getLineNum()), best1.str(), bestn.str());
      }
    }
    return utils::join(collector->collect(options_->get<bool>("n-best")), "\n");
  }

 private:
  Ptr<Options> options_;
  Ptr<ExpressionGraph> graph_;
  std::vector<Ptr<Scorer>> scorers_;
  std::vector<Ptr<Vocab>> srcVocabs_;
  Ptr<Vocab> trgVocab_;
  Ptr<const data::ShortlistGenerator> shortlist_;
};

void setError(char* error, size_t size, const char* message) {
  if (error == nullptr || size == 0) return;
  std::strncpy(error, message, size - 1);
  error[size - 1] = 0;
}

// Marian reads its options through one parser with global loggers: loading two directions at
// once (a pair through English) must take turns.
std::mutex& optionsLock() {
  static std::mutex lock;
  return lock;
}

}  // namespace

extern "C" {

// Loads a direction from `model`, `vocab` and `shortlist` (empty: none) to run on `threads` CPU
// threads. Returns the handle, or null with the reason in `error`. Slow (a second or more).
void* clipra_marian_open(const char* model, const char* vocab, const char* shortlist,
                         int threads, char* error, size_t error_size) {
  // The decoding settings Firefox uses for these models: greedy search, int8 products with
  // the model's own scaling, and the lexical shortlist.
  std::vector<std::string> args = {
      "marian",
      "--models", model,
      "--vocabs", vocab, vocab,
      "--beam-size", "1",
      "--normalize", "1.0",
      "--word-penalty", "0",
      "--max-length-factor", "2.0",
      "--mini-batch-words", "1024",
      "--workspace", "128",
      "--cpu-threads", std::to_string(threads),
      "--gemm-precision", "int8shiftAlphaAll",
      "--skip-cost",
      "--quiet",
      "--quiet-translation",
  };
  if (shortlist != nullptr && shortlist[0] != 0) {
    args.insert(args.end(), {"--shortlist", shortlist, "false"});
  }
  std::vector<char*> argv;
  for (auto& arg : args) argv.push_back(&arg[0]);
  try {
    std::lock_guard<std::mutex> guard(optionsLock());
    // Marian aborts the process on an error unless told to throw; a bad model file must not
    // close the app. (Its option parser still exits on an unknown option, so they are fixed.)
    marian::setThrowExceptionOnAbort(true);
    // Marian registers its loggers each time it reads options, and spdlog refuses a name it
    // already has: drop them, or the second model loaded fails.
    spdlog::drop("general");
    spdlog::drop("valid");
    auto options = marian::parseOptions(static_cast<int>(argv.size()), argv.data(),
                                        marian::cli::mode::translation, true);
    return new Translator(options);
  } catch (const std::exception& e) {
    setError(error, error_size, e.what());
    return nullptr;
  } catch (...) {
    setError(error, error_size, "Marian failed to load the model");
    return nullptr;
  }
}

// Translates `length` bytes of UTF-8 at `text`, one sentence per line. Returns the lines
// translated (as many) in a buffer for clipra_marian_free, with its length in `out_length`, or
// null with the reason in `error`.
char* clipra_marian_translate(void* handle, const char* text, size_t length, size_t* out_length,
                              char* error, size_t error_size) {
  auto* translator = static_cast<Translator*>(handle);
  try {
    std::string result = translator->run(std::string(text, length));
    char* out = static_cast<char*>(std::malloc(result.size() + 1));
    if (out == nullptr) {
      setError(error, error_size, "Out of memory");
      return nullptr;
    }
    std::memcpy(out, result.data(), result.size());
    out[result.size()] = 0;
    *out_length = result.size();
    return out;
  } catch (const std::exception& e) {
    setError(error, error_size, e.what());
    return nullptr;
  } catch (...) {
    setError(error, error_size, "Marian failed to translate");
    return nullptr;
  }
}

void clipra_marian_free(char* text) { std::free(text); }

void clipra_marian_close(void* handle) { delete static_cast<Translator*>(handle); }

}  // extern "C"
